# Sourced by real/forks and real/demo, with the cluster's environment and $programs, the directory of our programs.

for _ in $(seq 60); do vx machine list >/dev/null 2>&1 && break; sleep 1; done
operator=$VIRTAX_API_KEY
ids() { jq -r "[.. | .id? // empty | select(startswith(\"$1_\"))] | unique[]"; }
running() {
    for _ in $(seq 100); do
        [ "$(vx machine get "$1" --json | jq -r .phase)" = running ] && return
        sleep 0.2
    done
    return 1
}
# template <image> <memory> <program>...: a machine that waits for what it is to run, and a point of it with the
# programs in it; sets network, template, point and source.
template() {
    local image=$1 memory=$2 disk program
    shift 2
    network=$(vx network create --name forks --json | jq -r .id)
    disk=$(vx disk from-image "$image" --name forks --json | jq -r .id)
    vx disk wait "$disk" >/dev/null 2>&1
    template=$(vx machine create "$disk" --name forks --memory "$memory" ${cpus:+--cpus "$cpus"} --net "eth0=$network" --command /bin/sh \
        --json -- -c 'until [ -e /run-this ]; do sleep 0.05; done; . /run-this' | jq -r .id)
    running "$template"
    for program in "$@"; do
        vx machine exec "$template" --no-terminal --input -- \
            sh -c "cat >/bin/${program##*/} && chmod +x /bin/${program##*/}" <"$program"
    done
    point=$(vx machine capture "$template" --json | jq -r .id)
    vx point wait "$point" >/dev/null 2>&1
    source=$(vx point get "$point" --json | jq -r '.disks[] | select(.name == "boot") | .disk')
}
# begin <script> [MiB of each machine]: a machine that runs it, made with a new key that lets it come to $most machines; sets key,
# machine and VIRTAX_API_KEY, which is that key from here on.
begin() {
    local made disk
    # Newer rules are agreed on a little after every node runs what knows them.
    for _ in $(seq 90); do
        made=$(VIRTAX_API_KEY=$operator vx key create --from-point "$point" --network "$network" --machines "$most" \
            --cpus "$((most * ${cpus:-1}))" --memory "$((most * ${2:-1024}))M" --storage "$((900 + most * 20))G" --json 2>/dev/null) && break
        sleep 1
    done
    key=$(jq -r .key.id <<<"$made")
    VIRTAX_API_KEY=$(jq -r .secret <<<"$made")
    disk=$(vx disk copy "$source" --json | jq -r .id)
    vx disk wait "$disk" >/dev/null 2>&1
    machine=$(vx machine create "$disk" --point "$point" --net "eth0=$network" --json | jq -r .id)
    running "$machine"
    vx machine exec "$machine" --no-terminal --input -- sh -c 'cat >/run-that && mv /run-that /run-this' <<<"$1"
}
said() { timeout 5 vx machine logs "$machine" 2>&1 || true; }
# until_said <text> <seconds>
until_said() {
    for _ in $(seq "$2"); do
        said | grep -q "$1" && return
        sleep 1
    done
    echo "\"$1\" was not said in $2 s"
    said
    vx machine list
    return 1
}
# Everything there is in the cluster goes.
away() {
    local id
    export VIRTAX_API_KEY=$operator
    for id in $(vx machine list --json | ids mch); do
        for _ in $(seq 50); do
            vx machine stop --force "$id" >/dev/null 2>&1 || true # not while it is being captured
            vx machine remove "$id" >/dev/null 2>&1 && break
            sleep 0.2
        done
    done
    for id in $(vx point list --json | ids pnt); do vx point remove "$id" >/dev/null; done
    for id in $(vx disk list --json | ids dsk); do
        for _ in $(seq 50); do vx disk remove "$id" >/dev/null 2>&1 && break; sleep 0.2; done
    done
    for id in $(vx network list --json | ids net); do vx network remove "$id" >/dev/null; done
}
