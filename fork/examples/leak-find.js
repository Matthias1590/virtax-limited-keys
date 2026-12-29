// find <heap snapshot>: which object holds on to the most others, and who has it. Read in parts, since a snapshot of
// a large heap is longer than a string may be.
const fs = require('fs');
const bytes = fs.readFileSync(process.argv[2]);
const at = (text) => bytes.indexOf(text);
const numbers = (name) => {
    const list = [];
    let i = at(`"${name}":[`) + name.length + 4, n = 0, any = false;
    for (; ; i++) {
        const c = bytes[i];
        if (c >= 48 && c <= 57) { n = n * 10 + c - 48; any = true; }
        else { if (any) list.push(n); n = 0; any = false; if (c === 93) return list; }
    }
};
const meta = JSON.parse(bytes.subarray(at('"meta":') + 7, at(',"node_count"')));
const nodes = numbers('nodes'), edges = numbers('edges');
const strings = JSON.parse(bytes.subarray(at('"strings":') + 10, bytes.lastIndexOf('}')));
const N = meta.node_fields.length, E = meta.edge_fields.length;
const f = (name) => meta.node_fields.indexOf(name), named = meta.edge_types[0];
let most = { count: 0 }, first = 0;
const owner = new Map();
for (let node = 0; node < nodes.length; node += N) {
    const count = nodes[node + f('edge_count')];
    let kept = 0;
    for (let e = first; e < first + count; e++) if (named[edges[e * E]] === 'property' || named[edges[e * E]] === 'element') kept++;
    if (kept > most.count) most = { count: kept, node };
    first += count;
}
first = 0;
for (let node = 0; node < nodes.length; node += N) {
    const count = nodes[node + f('edge_count')];
    for (let e = first; e < first + count; e++)
        if (edges[e * E + 2] === most.node && named[edges[e * E]] === 'property') owner.set(`${strings[nodes[node + f('name')]]}.${strings[edges[e * E + 1]]}`, 1);
    first += count;
}
console.log(`${[...owner.keys()][0]} holds ${most.count} entries`);
