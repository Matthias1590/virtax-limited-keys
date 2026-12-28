# Sourced by real/up-two and real/up-three, on a throwaway machine with KVM alone: virtual machines with Ubuntu on it that
# are nodes of a cluster, and the network between them. Sets here, net, version and from.
# After scripts/workers-up.sh of github.com/nwabu001/headroom, which showed that this can be done on a GitHub runner.

version=${VIRTAX_VERSION:-0.1.25}
from=https://storage.googleapis.com/virtax-releases
image=https://cloud-images.ubuntu.com/releases/resolute/release/ubuntu-26.04-server-cloudimg-amd64.img
here=${REAL_DIR:-$HOME/virtax-real}
net=192.168.78
node() { echo "$net.$((10 + $1))"; }

[ -e /dev/kvm ] || { echo "$0: no /dev/kvm here" >&2; exit 1; }
if [ -n "${GITHUB_ACTIONS:-}" ]; then
    sudo rm -rf /usr/local/lib/android /usr/share/dotnet /usr/share/swift /opt/hostedtoolcache /opt/ghc /usr/local/.ghcup /opt/az /opt/microsoft /opt/google /usr/local/julia* /usr/lib/jvm
fi
sudo apt-get update -qq
sudo apt-get install -y -qq --no-install-recommends qemu-system-x86 qemu-utils cloud-image-utils >/dev/null
mkdir -p "$here/bin" && cd "$here"
curl -fsSL --retry 3 -o base.img "$image" &
for file in virtax-install-linux-x86_64 vx-linux-x86_64.tar.gz SHA256SUMS; do
    curl -fsSL --retry 3 -o "$file" "$from/releases/$version/$file"
done
sha256sum --check --ignore-missing --strict SHA256SUMS
install -m 755 virtax-install-linux-x86_64 bin/virtax-install
tar -xzf vx-linux-x86_64.tar.gz -C bin vx
wait %1

# The nodes' own network, and from there to the outside.
card=$(ip -4 route get 1.1.1.1 | sed -n 's/.* dev \([^ ]*\).*/\1/p')
sudo ip link add workers type bridge
sudo ip addr add "$net.1/24" dev workers
sudo ip link set workers up
sudo sysctl -qw net.ipv4.ip_forward=1
sudo iptables -t nat -A POSTROUTING -s "$net.0/24" ! -d "$net.0/24" -o "$card" -j MASQUERADE
sudo iptables -I FORWARD -i workers -j ACCEPT
sudo iptables -I FORWARD -o workers -j ACCEPT

mkdir -p ~/.ssh && chmod 700 ~/.ssh && chmod go-w ~
[ -e ~/.ssh/id_ed25519 ] || ssh-keygen -q -t ed25519 -N '' -f ~/.ssh/id_ed25519
cat ~/.ssh/id_ed25519.pub >>~/.ssh/authorized_keys && chmod 600 ~/.ssh/authorized_keys
sudo systemctl start ssh
ssh-keyscan "$net.1" >>~/.ssh/known_hosts 2>/dev/null

# nodes <name> <number> <processors> <memory>: starts them, and waits until they can be reached.
nodes() {
    local name=$1 number=$2 cpus=$3 memory=$4 i at
    for i in $(seq 0 $((number - 1))); do started "$i"; done
    for i in $(seq 0 $((number - 1))); do
        at=$(node "$i")
        for _ in $(seq 180); do ssh-keyscan -T 2 "$at" 2>/dev/null | grep -q . && break; sleep 1; done
        ssh-keyscan "$at" >>~/.ssh/known_hosts 2>/dev/null
        ssh "ubuntu@$at" 'cloud-init status --wait >/dev/null || true; uname -nr; free -m' || {
            tail -30 ./*.console
            return 1
        }
    done
}
started() {
    local i=$1 mac=52:54:00:78:00:1$i
    qemu-img create -q -f qcow2 -F qcow2 -b base.img "$name-$i.qcow2" 60G
    cat >"$name-$i.user" <<YAML
#cloud-config
hostname: $name-$i
ssh_authorized_keys: ["$(cat ~/.ssh/id_ed25519.pub)"]
YAML
    cat >"$name-$i.net" <<YAML
version: 2
ethernets:
  eth0:
    match: { macaddress: "$mac" }
    set-name: eth0
    addresses: [$(node $i)/24]
    routes: [{ to: default, via: $net.1 }]
    nameservers: { addresses: [1.1.1.1, 8.8.8.8] }
YAML
    cloud-localds -N "$name-$i.net" "$name-$i.seed" "$name-$i.user"
    sudo ip tuntap add "tap$i" mode tap
    sudo ip link set "tap$i" master workers up
    sudo qemu-system-x86_64 -name "$name-$i" -machine q35,accel=kvm -cpu host -smp "$cpus" \
        -m "$memory" -display none -daemonize -serial "file:$here/$name-$i.console" \
        -drive "file=$name-$i.qcow2,if=virtio,cache=unsafe" -drive "file=$name-$i.seed,if=virtio,format=raw" \
        -netdev "tap,id=n,ifname=tap$i,script=no,downscript=no" -device "virtio-net-pci,netdev=n,mac=$mac"
}

# ours_on <address>...: our programs in place of the released ones, on a node that is stopped.
ours_on() {
    local at program
    for at in "$@"; do
        for program in "$ours"/virtax-*; do
            ssh "ubuntu@$at" "sudo sh -c 'cat >/usr/local/bin/new && chmod 755 /usr/local/bin/new &&
                mv /usr/local/bin/new /usr/local/bin/${program##*/}'" <"$program"
        done
    done
}

# image_made <hosts>: mforkd's, in a registry on this machine, with those lines as its /etc/hosts.
image_made() {
    mkdir -p mforkd && cp "$MFORKD" mforkd/mforkd && printf '127.0.0.1 localhost\n%s\n' "${1:-}" >mforkd/hosts
    printf 'FROM ubuntu:26.04\nCOPY mforkd /bin/mforkd\nCOPY hosts /etc/hosts\nENTRYPOINT ["/bin/mforkd"]\n' >mforkd/Dockerfile
    sudo docker run -d --name registry --network host registry:2 >/dev/null
    sudo docker build -q -t localhost:5000/mforkd:1 mforkd && sudo docker push -q localhost:5000/mforkd:1
}
