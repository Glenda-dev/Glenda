'use strict';
const http = require('node:http');
const assert = require('node:assert/strict');
const { once } = require('node:events');

async function main() {
  const server = http.createServer((req, res) => res.end('glenda' + req.url));
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const { port } = server.address();
  try {
    await Promise.all([1, 2, 3, 4].map(async i => {
      const req = http.get({ host: '127.0.0.1', port, path: '/' + i, agent: false });
      const [res] = await once(req, 'response');
      assert.equal(res.statusCode, 200);
      let body = '';
      for await (const chunk of res) body += chunk;
      assert.equal(body, 'glenda/' + i);
    }));
    console.log('node-http-ok');
  } finally {
    server.close();
  }
}
main().catch(e => { console.error(e); process.exitCode = 1; });
