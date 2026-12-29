// One request after another, every 50 ms: "<when> <ms it took>" for each, as one user of the site has it.
const http = require('http');
const ask = () => {
    const from = Date.now();
    http.get({ port: 3000 }, (answer) => {
        answer.resume();
        answer.on('end', () => { console.log(from, Date.now() - from); setTimeout(ask, 50); });
    }).on('error', () => { console.log(from, 'error'); setTimeout(ask, 50); });
};
ask();
