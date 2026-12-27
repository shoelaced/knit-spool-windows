// A minimal Knit client for tests: stores a made-up message on a running spool, or checks that it is
// still there. The protocol is docs/SPOOL_PROTOCOL.md in getknit/knit.
//
//   SPOOL_URL='ws://127.0.0.1:9470/spool/v1?k=…' node packaging/spool-client.js put|get
'use strict';
const { createHash } = require('node:crypto');

const sha256 = (data) => createHash('sha256').update(data).digest();

// ---- the part of CBOR that the protocol uses ----

function head(major, n) {
  if (n < 24) return Buffer.from([(major << 5) | n]);
  const [info, size] = n < 0x100 ? [24, 1] : n < 0x10000 ? [25, 2] : n < 0x100000000 ? [26, 4] : [27, 8];
  const b = Buffer.alloc(1 + size);
  b[0] = (major << 5) | info;
  if (size === 8) b.writeBigUInt64BE(BigInt(n), 1);
  else b.writeUIntBE(n, 1, size);
  return b;
}
function encode(v) {
  if (typeof v === 'number') return head(0, v);
  if (Buffer.isBuffer(v)) return Buffer.concat([head(2, v.length), v]);
  if (typeof v === 'string') return Buffer.concat([head(3, Buffer.byteLength(v)), Buffer.from(v)]);
  if (Array.isArray(v)) return Buffer.concat([head(4, v.length), ...v.map(encode)]);
  const entries = Object.entries(v);
  return Buffer.concat([head(5, entries.length), ...entries.flatMap(([k, x]) => [encode(k), encode(x)])]);
}
function decode(buf) {
  let at = 0;
  const item = () => {
    const [major, info] = [buf[at] >> 5, buf[at] & 31];
    at += 1;
    let n = info;
    if (info >= 24 && info <= 27) {
      const size = 1 << (info - 24);
      n = size === 8 ? Number(buf.readBigUInt64BE(at)) : buf.readUIntBE(at, size);
      at += size;
    }
    switch (major) {
      case 0: return n;
      case 1: return -1 - n;
      case 2: return buf.subarray(at, (at += n));
      case 3: return buf.toString('utf8', at, (at += n));
      case 4: return Array.from({ length: n }, item);
      case 5: return Object.fromEntries(Array.from({ length: n }, () => [item(), item()]));
      case 7: return { 20: false, 21: true }[info] ?? null;
      default: throw new Error(`unexpected CBOR type ${major}`);
    }
  };
  return item();
}

// ---- the client ----

// Connects, and returns `ask`, which sends a record and resolves to every record up to the one that
// `last` accepts.
function connect(url) {
  return new Promise((resolve, reject) => {
    const ws = new WebSocket(url);
    ws.binaryType = 'arraybuffer';
    let waiting = null;
    let q = 0;
    const fail = (why) => (waiting ? waiting.reject : reject)(new Error(why));
    ws.onerror = () => fail("couldn't connect to the spool");
    ws.onclose = (e) => fail(`the spool closed the connection (${e.code})`);
    ws.onmessage = (e) => {
      const r = decode(Buffer.from(e.data));
      if (r.t === 'hello') {
        ws.send(encode({ t: 'hello', v: 1 }));
        return resolve({ ask, close: () => ws.close() });
      }
      if (!waiting) return;
      waiting.got.push(r);
      if (r.t === 'err') return waiting.reject(Object.assign(new Error(`the spool answered "${r.code}"`), { code: r.code }));
      if (waiting.last(r)) waiting.resolve(waiting.got);
    };
    const ask = (record, last) =>
      new Promise((res, rej) => {
        const timer = setTimeout(() => rej(new Error('the spool did not answer')), 15000);
        const end = (f) => (x) => { clearTimeout(timer); waiting = null; f(x); };
        waiting = { got: [], last, resolve: end(res), reject: end(rej) };
        ws.send(encode({ ...record, q: (q += 1) }));
      });
  });
}

const subscribe = (c, scope) =>
  c.ask({ t: 'sub', subs: [{ scope, bounds: { maxFrames: 100, ttlMs: 86400000, maxBlob: 65536 } }] }, (r) => r.t === 'digest');

async function main(what, url) {
  const scope = sha256('knit-spool-windows test conversation');
  const data = Buffer.from('a message from before the update');
  const blobId = sha256(data);
  const c = await connect(url);
  await subscribe(c, scope);
  if (what === 'put') {
    await c.ask({ t: 'push', scope, blobId, data }, (r) => r.t === 'ok');
  } else {
    const got = await c.ask({ t: 'pull', scope, blobIds: [blobId] }, (r) => r.t === 'ok');
    if (!got.some((r) => r.t === 'blob' && data.equals(r.data))) throw new Error('the message is gone');
  }
  c.close();
  console.log(what === 'put' ? 'message stored' : 'message still there');
}

module.exports = { connect, subscribe, sha256 };
if (require.main === module) {
  const what = process.argv[2];
  if (!['put', 'get'].includes(what) || !process.env.SPOOL_URL) throw new Error('usage: SPOOL_URL=… node spool-client.js put|get');
  main(what, process.env.SPOOL_URL).catch((e) => { console.error(e.message); process.exit(1); });
}
