const { Client } = require('ssh2');
const fs = require('fs'); const os = require('os'); const path = require('path');
const DEPLOY = require('./deploy-config');
const KEY = path.join(os.homedir(), '.ssh', 'kunkun_admin_ed25519');
const LOCAL = "E:/flashtool/.s64";
const CMD = "cd /www/wwwroot/KunClient-qqbot && ./.venv/bin/python /tmp/t.py 2>&1 | grep -E '^R ' | head -40; rm -f /tmp/t.py";
const conn = new Client();
conn.on('ready', () => {
  conn.sftp((err, sftp) => {
    if (err) { console.error('SFTP', err.message); conn.end(); process.exit(2); }
    sftp.fastPut(path.join(LOCAL, 't.py'), '/tmp/t.py', (e) => {
      if (e) { console.error('PUT', e.message); conn.end(); process.exit(2); }
      conn.exec(CMD, (e2, st) => {
        if (e2) { console.error('EXEC', e2.message); conn.end(); process.exit(2); }
        st.on('data', d => process.stdout.write(d.toString()));
        st.stderr.on('data', d => process.stderr.write(d.toString()));
        st.on('close', c => { conn.end(); process.exit(c || 0); });
      });
    });
  });
}).on('error', e => { console.error('SSH', e.message); process.exit(3); })
  .connect({ host: DEPLOY.host, port: DEPLOY.port, username: DEPLOY.username,
    ...(fs.existsSync(KEY) ? { privateKey: fs.readFileSync(KEY) } : { password: DEPLOY.password }), readyTimeout: 25000 });