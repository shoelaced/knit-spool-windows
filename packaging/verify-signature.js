// Checks a file's updater signature (<file>.sig) against the public key built into the app, and that
// it was signed as the given version.
// Usage: node packaging/verify-signature.js <file> <version> [public key]
const fs = require('fs');
const path = require('path');
const crypto = require('crypto');

const [file, version, givenKey] = process.argv.slice(2);
const fail = (msg) => { console.error(`::error::${msg}`); process.exit(1); };
if (!file || !version) fail('usage: verify-signature.js <file> <version> [public key]');

const conf = JSON.parse(fs.readFileSync(path.join(__dirname, '../app/src-tauri/tauri.conf.json'), 'utf8'));
// Tauri wraps minisign's text files in base64.
const lines = (b64) => Buffer.from(b64.trim(), 'base64').toString('utf8').split(/\r?\n/);
const key = Buffer.from(lines(givenKey || conf.plugins.updater.pubkey)[1], 'base64'); // 2 algorithm, 8 key id, 32 key
const [, sigLine, trusted, globalLine] = lines(fs.readFileSync(`${file}.sig`, 'utf8'));
const sig = Buffer.from(sigLine, 'base64'); // 2 algorithm, 8 key id, 64 signature
if (key.length !== 42 || sig.length !== 74) fail('the key or signature has an unexpected size');
if (sig.toString('latin1', 0, 2) !== 'ED') fail('unexpected signature type');
if (!sig.subarray(2, 10).equals(key.subarray(2, 10))) fail('signed with a different key than the app trusts');

const publicKey = crypto.createPublicKey({
  key: { kty: 'OKP', crv: 'Ed25519', x: key.subarray(10).toString('base64url') },
  format: 'jwk',
});
const hash = crypto.createHash('blake2b512').update(fs.readFileSync(file)).digest();
if (!crypto.verify(null, hash, publicKey, sig.subarray(10))) fail('the signature does not match the file');
const comment = trusted.replace(/^trusted comment: /, '');
const signedComment = Buffer.concat([sig.subarray(10), Buffer.from(comment)]);
if (!crypto.verify(null, signedComment, publicKey, Buffer.from(globalLine, 'base64'))) fail("the signature's comment was changed");
if (!comment.split('\t').includes(`version:${version}`)) fail(`not signed as version ${version}: ${comment}`);
console.log(`signature OK: ${comment}`);
