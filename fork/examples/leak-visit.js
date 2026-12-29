// visit <count>: that many visitors without a cookie, as search robots and health checks are.
const http = require('http');
const agent = new http.Agent({ keepAlive: true, maxSockets: 32 });
let left = +process.argv[2];
const one = () => {
    if (left-- <= 0) return;
    http.get({ port: 3000, agent }, (answer) => { answer.resume(); answer.on('end', one); }).on('error', () => setTimeout(one, 100));
};
for (let i = 0; i < 32; i++) one();
