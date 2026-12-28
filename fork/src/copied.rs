//! What is done around a fork: a copy ends the connections to the outside
//! that are the original's, and what the machine's owner wants done before,
//! and after it on either side, is done, as pthread_atfork(3) has it.
//!
//! The kernel's own random numbers are not among it. Virtax tells the kernel
//! of a machine started from a point that it is another machine, and the
//! kernel seeds itself anew. What a program made of them before, a program
//! has to make again: that is what [`HOOKS`] are for.

use std::collections::HashSet;
use std::ffi::{c_int, c_long, c_void};
use std::fs::{self, File};
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::Command;

/// In here are the directories `before.d`, `original.d` and `copy.d`. The
/// programs in them are run in the order of their names: before a fork; in the
/// machine that asked, before its call returns, also when that made no copy;
/// and in every copy, as `<program> <nth>`, before the call returns there.
pub const HOOKS: &str = "/etc/mfork";

const PIDFD_OPEN: c_long = 434;
const PIDFD_GETFD: c_long = 438;

unsafe extern "C" {
    fn syscall(number: c_long, ...) -> c_long;
    fn connect(socket: c_int, address: *const c_void, length: u32) -> c_int;
    fn setsockopt(
        socket: c_int,
        level: c_int,
        name: c_int,
        value: *const c_void,
        length: u32,
    ) -> c_int;
}

/// The address and state a line of `/proc/net/tcp` or `tcp6` is about, and
/// the socket's inode.
fn socket(line: &str) -> Option<(IpAddr, u8, u64)> {
    let mut words = line.split_whitespace().skip(1);
    let (address, _port) = words.next()?.split_once(':')?;
    let state = u8::from_str_radix(words.nth(1)?, 16).ok()?;
    let inode = words.nth(5)?.parse().ok()?;
    // Words of 32 bits as they lie in memory, each written as a number.
    let mut bytes = Vec::new();
    for at in (0..address.len()).step_by(8) {
        let word = u32::from_str_radix(address.get(at..at + 8)?, 16).ok()?;
        bytes.extend(word.to_ne_bytes());
    }
    let address = match <[u8; 4]>::try_from(bytes.as_slice()) {
        Ok(four) => IpAddr::V4(Ipv4Addr::from(four)),
        Err(_) => Ipv6Addr::from(<[u8; 16]>::try_from(bytes).ok()?).to_canonical(),
    };
    Some((address, state, inode))
}

/// The addresses this machine has now, as the kernel's tables show them.
fn own(trie: &str, interfaces: &str) -> HashSet<IpAddr> {
    let mut found = HashSet::new();
    let mut last = None;
    for line in trie.lines() {
        if let Some((_, address)) = line.split_once("|-- ") {
            last = address.trim().parse::<Ipv4Addr>().ok();
        } else if line.contains("/32 host LOCAL") {
            found.extend(last.map(IpAddr::V4));
        }
    }
    for line in interfaces.lines() {
        let digits = line.split_whitespace().next().unwrap_or_default();
        if let Ok(address) = u128::from_str_radix(digits, 16) {
            found.insert(IpAddr::V6(Ipv6Addr::from(address)));
        }
    }
    found
}

/// The connections made from an address this machine no longer has. A socket
/// that only listens is on no address of its own, or can't be helped.
fn orphans() -> io::Result<HashSet<u64>> {
    const LISTENS: u8 = 10;
    const CLOSED: u8 = 7;
    let has = own(
        &fs::read_to_string("/proc/net/fib_trie")?,
        &fs::read_to_string("/proc/net/if_inet6").unwrap_or_default(),
    );
    let tables = ["/proc/net/tcp", "/proc/net/tcp6"].map(|table| fs::read_to_string(table));
    Ok(tables
        .iter()
        .flatten()
        .flat_map(|table| table.lines().skip(1))
        .filter_map(socket)
        .filter(|(address, state, _)| {
            ![LISTENS, CLOSED].contains(state)
                && !address.is_loopback()
                && !address.is_unspecified()
                && !has.contains(address)
        })
        .map(|(_, _, inode)| inode)
        .collect())
}

/// Whether what is done to `socket` from here on is done without a word to
/// its other end.
fn silent(socket: &File, silent: bool) {
    const TCP: c_int = 6;
    const REPAIR: c_int = 19;
    // -1 is off without asking the other end for its window.
    let value: c_int = if silent { 1 } else { -1 };
    // SAFETY: the pointer is to the four bytes that are said, for the call
    // alone.
    unsafe {
        setsockopt(
            socket.as_raw_fd(),
            TCP,
            REPAIR,
            (&raw const value).cast(),
            4,
        );
    }
}

/// Ends the connection `fd` of the process `process`, if it is the socket
/// `inode` still.
fn cut(process: u32, fd: c_int, inode: u64) -> io::Result<()> {
    let checked = |made: c_long| match c_int::try_from(made) {
        // SAFETY: a file descriptor the kernel has just made for us alone.
        Ok(made) if made >= 0 => Ok(unsafe { File::from_raw_fd(made) }),
        _ => Err(io::Error::last_os_error()),
    };
    // SAFETY: neither call takes a pointer.
    let owner = checked(unsafe { syscall(PIDFD_OPEN, process, 0) })?;
    // SAFETY: as above.
    let same = checked(unsafe { syscall(PIDFD_GETFD, owner.as_raw_fd(), fd, 0) })?;
    if same.metadata()?.ino() != inode {
        return Ok(());
    }
    // The other end talks with the original still, and would take a goodbye
    // from here for the original's. Without the right to be silent there is
    // the worker, which lets nothing out of a machine under another address.
    silent(&same, true);
    // To connect to an address of no family is to end the connection there is:
    // whoever reads from it or writes to it is told so.
    let nowhere = [0_u8; 16];
    // SAFETY: the pointer is to as many bytes as are said, for the call alone.
    let ended = match unsafe { connect(same.as_raw_fd(), nowhere.as_ptr().cast(), 16) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    };
    silent(&same, false);
    ended
}

/// Ends the connections the original had to the outside. They are the
/// original's still, and nothing sent from here on them arrives: without this
/// a program would wait for minutes to find out. Only those of processes this
/// one may look into: all of them, for root.
pub fn connections_cut() -> io::Result<usize> {
    let orphans = orphans()?;
    let mut cuts = 0;
    if orphans.is_empty() {
        return Ok(cuts);
    }
    for process in fs::read_dir("/proc")?.flatten() {
        let Some(id) = process.file_name().to_str().and_then(|id| id.parse().ok()) else {
            continue;
        };
        let Ok(files) = fs::read_dir(process.path().join("fd")) else {
            continue;
        };
        for file in files.flatten() {
            let inode = fs::read_link(file.path()).ok().and_then(|to| {
                let to = to.to_str()?.strip_prefix("socket:[")?.strip_suffix(']')?;
                to.parse::<u64>().ok()
            });
            let fd = file.file_name().to_str().and_then(|fd| fd.parse().ok());
            if let (Some(inode), Some(fd)) = (inode, fd)
                && orphans.contains(&inode)
                && cut(id, fd, inode).is_ok()
            {
                cuts += 1;
            }
        }
    }
    Ok(cuts)
}

/// Runs what the owner of the machine put in the directory `when`.
pub(crate) fn hooks(when: &str, words: &[String]) {
    let Ok(hooks) = fs::read_dir(Path::new(HOOKS).join(when)) else {
        return;
    };
    let mut hooks: Vec<_> = hooks.flatten().map(|hook| hook.path()).collect();
    hooks.sort();
    for hook in hooks {
        match Command::new(&hook).args(words).status() {
            Ok(status) if status.success() => {}
            Ok(status) => eprintln!("mfork: {}: {status}", hook.display()),
            Err(error) => eprintln!("mfork: {}: {error}", hook.display()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::time::Duration;

    #[test]
    fn a_line_of_the_kernels_table_is_read() {
        let line = "   0: 0200400A:C350 0A00400A:0050 01 00000000:00000000 00:00000000 00000000     0        0 4242 1 0000000000000000 20 4 30 10 -1";
        let (address, state, inode) = socket(line).expect("a socket");
        assert_eq!((state, inode), (1, 4242));
        if cfg!(target_endian = "little") {
            assert_eq!(address, IpAddr::from([10, 64, 0, 2]));
        }
        let mapped = line.replace("0200400A:", "0000000000000000FFFF00000200400A:");
        if cfg!(target_endian = "little") {
            assert_eq!(socket(&mapped).expect("a socket").0, address);
        }
    }

    #[test]
    fn the_machines_own_addresses_are_found() {
        let trie = "Main:\n  +-- 0.0.0.0/0 3 0 5\n     |-- 10.64.0.0\n        /16 link UNICAST\n     |-- 10.64.0.2\n        /32 host LOCAL\n";
        let has = own(trie, "fe800000000000000000000000000001 02 40 20 80 eth0\n");
        assert_eq!(has.len(), 2);
        assert!(has.contains(&IpAddr::from([10, 64, 0, 2])));
        assert!(!has.contains(&IpAddr::from([10, 64, 0, 0])));
    }

    #[test]
    fn whoever_reads_from_a_connection_that_is_cut_is_told() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a listener");
        let at = listener.local_addr().expect("an address");
        let mut one = TcpStream::connect(at).expect("a connection");
        let (mut other, _) = listener.accept().expect("its other end");
        let fd = one.as_raw_fd();
        let inode = File::from(std::os::fd::OwnedFd::from(one.try_clone().expect("a copy")))
            .metadata()
            .expect("what it is")
            .ino();
        match cut(std::process::id(), fd, inode + 1) {
            // A container may not let a process look into another, or itself.
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => return,
            other => other.expect("left alone"),
        }
        other.write_all(b"a").expect("not cut: it was another socket");
        one.read_exact(&mut [0]).expect("what was sent");
        let reads = std::thread::spawn(move || one.read(&mut [0]));
        std::thread::sleep(Duration::from_millis(100));
        cut(std::process::id(), fd, inode).expect("cut");
        reads.join().expect("a reader").expect_err("no more");
    }
}
