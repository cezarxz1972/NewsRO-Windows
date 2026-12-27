// A tiny company proxy: serves the setup script (PAC) and forwards CONNECT, writing down each host.
import { appendFileSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { connect } from 'node:net';

const log = process.argv[2];
writeFileSync(log, '');
const server = createServer((req, res) => {
  appendFileSync(log, `GET ${req.url}\n`);
  res.writeHead(200, { 'Content-Type': 'application/x-ns-proxy-autoconfig' });
  res.end('function FindProxyForURL(url, host) { return "PROXY 127.0.0.1:8899"; }');
});
server.on('connect', (req, client, head) => {
  appendFileSync(log, `CONNECT ${req.url}\n`);
  const [host, port] = req.url.split(':');
  const site = connect(Number(port), host, () => {
    client.write('HTTP/1.1 200 OK\r\n\r\n');
    site.write(head);
    site.pipe(client).pipe(site);
  });
  site.on('error', () => client.destroy());
  client.on('error', () => site.destroy());
});
server.listen(8899, '127.0.0.1');
