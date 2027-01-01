// 一次性：把本地 rust 源码 zip 上传到构建机（用于线上重编译 kun-server）。
const { Client } = require('ssh2');
const fs = require('fs');
const os = require('os');
const path = require('path');
const DEPLOY = require('./deploy-config');

const KEY = path.join(os.homedir(), '.ssh', 'kunkun_admin_ed25519');
const local = process.argv[2];
const remote = process.argv[3];
if (!local || !remote) {
  console.error('用法: node tools/upload-rust-src.js <本地zip> <远端zip路径>');
  process.exit(1);
}

const conn = new Client();
conn.on('ready', () => {
  conn.exec('mkdir -p ' + path.posix.dirname(remote), (err) => {
    if (err) { console.error('MKDIR ERR:', err.message); conn.end(); process.exit(1); }
    conn.sftp((sftpErr, sftp) => {
      if (sftpErr) { console.error('SFTP ERR:', sftpErr.message); conn.end(); process.exit(1); }
      const rs = fs.createReadStream(local);
      const ws = sftp.createWriteStream(remote);
      rs.on('error', e => { console.error('READ ERR:', e.message); conn.end(); process.exit(1); });
      ws.on('error', e => { console.error('WRITE ERR:', e.message); conn.end(); process.exit(1); });
      ws.on('close', () => {
        console.log('UPLOADED', remote, fs.statSync(local).size);
        conn.end();
      });
      rs.pipe(ws);
    });
  });
}).on('error', e => { console.error('SSH ERR:', e.message); process.exit(2); })
  .connect({
    host: DEPLOY.host, port: DEPLOY.port, username: DEPLOY.username,
    ...(fs.existsSync(KEY) ? { privateKey: fs.readFileSync(KEY) } : { password: DEPLOY.password }),
    readyTimeout: 20000,
  });
