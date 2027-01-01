#!/usr/bin/env node
// 更新包签名工具（构建机离线使用）：生成 version\nfile\nsha256 的 ECDSA-P256-SHA256 签名清单。
// 🔴 私钥绝不进仓库、绝不上服务器；缺少 --key 或文件不存在时直接失败（fail closed）。
//    验证端为 kun-app::update::P256Verifier（内置公钥为空 = 拒绝所有包）。
//
// 用法：
//   node sign-update.mjs --key <private.pem> --version 3.1.8 --file KunClient-3.1.8.exe \
//        --package <path-to-exe> --out <manifest.json>

import fs from 'node:fs';
import path from 'node:path';
import { createHash, createSign } from 'node:crypto';

function arg(name, required = true) {
  const i = process.argv.indexOf(`--${name}`);
  if (i < 0) {
    if (required) throw new Error(`缺少参数 --${name}`);
    return undefined;
  }
  return process.argv[i + 1];
}

try {
  const keyPath = arg('key');
  const version = arg('version');
  const file = arg('file');
  const packagePath = arg('package');
  const out = arg('out');

  if (!fs.existsSync(keyPath)) throw new Error(`私钥不存在: ${keyPath}`);
  if (!fs.existsSync(packagePath)) throw new Error(`更新包不存在: ${packagePath}`);

  const privateKey = fs.readFileSync(keyPath);
  const sha256 = createHash('sha256').update(fs.readFileSync(packagePath)).digest('hex');
  const payload = `${version}\n${path.basename(file)}\n${sha256}`;
  const signer = createSign('sha256');
  signer.update(payload, 'utf8');
  // Node 的 ECDSA 签名默认是 DER 编码；Rust 端 Signature::from_der 直接可验。
  const signature = signer.sign(privateKey).toString('base64');

  const manifest = { version, file: path.basename(file), sha256, sig: signature };
  const target = path.resolve(out);
  fs.mkdirSync(path.dirname(target), { recursive: true });
  fs.writeFileSync(target, JSON.stringify(manifest, null, 2) + '\n', 'utf8');
  console.log(`已生成签名清单: ${target}`);
  console.log(`sha256=${sha256}`);
} catch (e) {
  console.error(`签名失败: ${e.message}`);
  process.exit(1);
}
