const { Client } = require('ssh2');
const DEPLOY = require('./deploy-config');
const fs = require('fs');
const conn = new Client();
const key = fs.readFileSync(process.env.USERPROFILE + '/.ssh/kunkun_admin_ed25519', 'utf8');
conn.on('ready', () => {
  console.log('✅ ssh2 连接成功');
  conn.exec('hostname; uptime; echo SSH2_OK', (err, stream) => {
    if (err) { console.error('exec 失败:', err); conn.end(); return; }
    let out = '';
    stream.on('data', (d) => { out += d.toString(); });
    stream.on('close', () => { console.log(out); conn.end(); });
  });
}).on('error', (e) => {
  console.error('❌ ssh2 连接失败:', e.message);
  process.exit(1);
}).connect({
  host: DEPLOY.host, port: DEPLOY.port, username: DEPLOY.username,
  privateKey: key, readyTimeout: 30000,
});
