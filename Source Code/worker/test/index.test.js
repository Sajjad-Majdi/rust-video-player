import test from 'node:test';
import assert from 'node:assert/strict';
import { register } from 'node:module';
import { DatabaseSync } from 'node:sqlite';

// Node has no `cloudflare:workers`; an empty base class is all the code needs from it here.
register(`data:text/javascript,${encodeURIComponent(`
  export const resolve = (s, c, n) => s === 'cloudflare:workers' ? { url: 'cf:w', shortCircuit: true } : n(s, c);
  export const load = (u, c, n) => u === 'cf:w' ? { format: 'module', shortCircuit: true, source: 'export class DurableObject {} export class WorkerEntrypoint { constructor(ctx, env) { this.ctx = ctx; this.env = env; } }' } : n(u, c);`)}`);
const { default: worker, Cached, Quota, episodeFits, guessSlugs, parsePage, readQuery, samePicture, slugHint, slugOf } = await import('../src/index.js');

const KEY = 'SECRET-KEY-123';
const q = (s) => readQuery(new URLSearchParams(s));
const page = (title, year, imdb, slug, rows) => `<h2>\n ${title}\n <a class="imdb" href="https://www.imdb.com/title/${imdb}">Imdb</a></h2>
  <li> <strong>Year: </strong> ${year} </li><ul class='sublist larglist'>${rows.map(([id, ...n]) => `<li class='item '><ul class='scrolllist'>
  ${n.map((x) => `<li>${x}</li>`).join('')}</ul><a class='download icon-download' href='/subtitles/${slug}/farsi_persian/${id}'></a></li>`).join('')}</ul>`;
const sub = (o = {}) => ({
  release_name: 'Film.2019.1080p.BluRay', releases: ['Film.2019.1080p.BluRay'], url: `/subtitle/11-22.zip?api_key=${KEY}`, season: 0,
  episode: null, episode_from: null, episode_end: 0, language: 'FA', hi: false, author: 'x', name: 'a.zip', ...o,
});

// All lines of an answer as one object.
function collect(text) {
  const o = { subs: [], notes: [], done: [], end: false, error: null };
  for (const l of text.trim().split('\n').map((x) => JSON.parse(x))) {
    if (l.subs) o.subs.push(...l.subs);
    if (l.note) o.notes.push(l.note);
    if (l.done) o.done.push(l.done);
    if (l.end) o.end = true;
    if (l.error) o.error = l.error;
  }
  return o;
}

async function run(path, routes, env = {}) {
  const old = globalThis.fetch;
  const asked = [];
  globalThis.fetch = async (u) => {
    asked.push(String(u));
    for (const [k, v] of routes) {
      if (!String(u).includes(k)) continue;
      const r = v(String(u));
      if (r instanceof Error) throw r;
      return r;
    }
    return new Response('', { status: 404 });
  };
  try {
    const all = { SUBDL_API_KEY: ` ${KEY}\r\n`, ...env };
    const ctx = { waitUntil() {}, exports: { Cached: new Cached({}, all) } };
    const r = await worker.fetch(new Request('https://w.test' + path), all, ctx);
    const text = new TextDecoder().decode(await r.arrayBuffer());
    assert.ok(!text.includes(KEY), 'the key must never leave');
    for (const [, v] of r.headers) assert.ok(!v.includes(KEY));
    return { status: r.status, text, json: () => collect(text), asked, headers: r.headers };
  } finally {
    globalThis.fetch = old;
  }
}
const J = (o, status = 200) => () => new Response(JSON.stringify(o), { status });

test('reads only sane queries', () => {
  assert.deepEqual(q('t=Dune&y=2021&l=fa,en,fa'), { title: 'Dune', year: 2021, season: null, episode: null, langs: ['fa', 'en'] });
  for (const bad of ['', 't=&l=fa', 't=a', 't=a&l=farsi', 't=a&l=fa&y=20x1', 't=a&l=fa,en,ar,tr,fr', `t=${'a'.repeat(121)}&l=fa`]) assert.equal(q(bad), null, bad);
});

test('builds film addresses', () => {
  assert.equal(slugOf("Ocean's Eleven"), 'oceans-eleven');
  assert.equal(slugOf('Amélie'), 'amelie');
  assert.deepEqual(guessSlugs(q('t=Dune&y=2021&l=fa')), ['dune-2021', 'dune']);
  assert.deepEqual(guessSlugs(q('t=Breaking Bad&s=5&e=3&l=fa')), ['breaking-bad-fifth-season']);
  assert.deepEqual(guessSlugs(q('t=جدایی&l=fa')), []);
  assert.equal(slugHint('SUBDL::parasite-gisaengchung-2019-2-2031440.zip'), 'parasite-gisaengchung-2019-2');
  assert.equal(slugHint('SUBDL.com::inception378920.zip'), 'inception');
  assert.equal(slugHint('SUBDL.com::breaking.bad.fifth.season737476.zip'), 'breaking-bad-fifth-season');
  assert.equal(slugHint('SUBDL::oppenheimer-farsi_persian-3223929.zip'), 'oppenheimer');
  assert.equal(slugHint('breaking-bad-fifth-season_farsi_persian-606421.rar'), 'breaking-bad-fifth-season');
  assert.equal(slugHint('Dune.2021.1080p.WEB.zip'), null);
});

test('episode filter', () => {
  assert.ok(episodeFits(['Show.S05E03.720p'], 5, 3));
  assert.ok(!episodeFits(['Show.S05E04.720p'], 5, 3));
  assert.ok(episodeFits(['Show S05E01-E08 1080p'], 5, 3));
  assert.ok(episodeFits(['Show.S05.1080p.x264'], 5, 3));
  assert.ok(!episodeFits(['Show Episode 7'], 5, 3));
  assert.ok(episodeFits(['Show.S05E04', 'Show.S05E03'], 5, 3));
  assert.ok(!episodeFits(['Show.S05E04-1080p'], 5, 9));
  assert.ok(!episodeFits(['Show.S05E02-720p-DD5.1'], 5, 3));
  assert.ok(!episodeFits(['Breaking Bad05x01Live'.replace('Live', ' Live')], 5, 3));
  assert.ok(episodeFits(['Show Season 5 DD5.1x264'], 5, 3));
});

test('the same name is not the same film', () => {
  const p = parsePage(page('Parasite', 1982, 'tt0084472', 'parasite', []), 'parasite', 'farsi_persian');
  assert.ok(!samePicture(p, q('t=Parasite&y=2019&l=fa'), { imdb: 'tt6751668', name: 'Parasite', year: 2019 }));
  assert.ok(!samePicture(p, q('t=Parasite&y=2019&l=fa'), null));
  assert.ok(samePicture(p, q('t=Parasite&y=1982&l=fa'), null));
  assert.throws(() => parsePage('<html>new look</html>', 'a', 'b'));
});

test('both sources in one shape, no key in it', async () => {
  const r = await run('/v2/search?t=Film&y=2019&l=fa', [
    ['api.subdl.com', J({
      status: true, totalPages: 1, results: [{ imdb_id: 'tt1', name: 'Film', year: 2019 }],
      subtitles: [sub(), sub({ url: `/subtitle/3-4.rar?api_key=${KEY}` }), sub({ author: 'SUBDL AI', url: `/subtitle/5-6.zip?api_key=${KEY}` })],
    })],
    ['/subtitles/film-2019/', () => new Response(page('Film', 2019, 'tt1', 'film-2019', [[77, 'Film.2019.WEB &amp; BluRay', 'Film 2']]))],
  ]);
  assert.equal(r.status, 200);
  assert.deepEqual(r.json().subs, [
    { src: 'subdl', id: '11-22', lang: 'fa', names: ['Film.2019.1080p.BluRay'], hi: false, auto: false, ep: null },
    { src: 'subdl', id: '5-6', lang: 'fa', names: ['Film.2019.1080p.BluRay'], hi: false, auto: true, ep: null },
    { src: 'subf2m', id: 'film-2019/farsi_persian/77', lang: 'fa', names: ['Film.2019.WEB & BluRay', 'Film 2'], hi: false, auto: false, ep: null },
  ]);
  assert.deepEqual([r.json().done, r.json().end], [['fa'], true]);
  assert.match(r.headers.get('cache-control'), /no-store, no-transform/);
});

test('uses the older address when the guess is another film', async () => {
  const r = await run('/v2/search?t=Parasite&y=2019&l=fa', [
    ['api.subdl.com', J({ status: true, results: [{ imdb_id: 'tt6751668', name: 'Parasite', year: 2019 }], subtitles: [sub({ name: 'SUBDL::parasite-gisaengchung-2019-2-2031440.zip' })] })],
    ['/subtitles/parasite-gisaengchung-2019-2/', () => new Response(page('Parasite', 2019, 'tt6751668', 'parasite-gisaengchung-2019-2', [[5, 'Parasite.2019']]))],
    ['/subtitles/parasite/', () => new Response(page('Parasite', 1982, 'tt0084472', 'parasite', [[9, 'Parasite.1982']]))],
  ]);
  assert.deepEqual(r.json().subs.map((s) => s.id), ['11-22', 'parasite-gisaengchung-2019-2/farsi_persian/5']);
});

test('one source down still answers, both down is an error', async () => {
  const good = J({ status: true, results: [{ imdb_id: 'tt1', name: 'Film', year: 2019 }], subtitles: [sub()] });
  for (const bad of [() => new Error(`connect failed ?api_key=${KEY}`), () => new Response('<html>other</html>'), () => new Response('', { status: 403 })]) {
    const r = await run('/v2/search?t=Film&y=2019&l=fa', [['api.subdl.com', good], ['subf2m.co', bad]]);
    assert.equal(r.status, 200);
    assert.equal(r.json().subs.length, 1);
    assert.equal(r.json().notes[0].src, 'subf2m');
    assert.ok(r.json().end);
  }
  const s = await run('/v2/search?t=Film&y=2019&l=fa', [
    ['api.subdl.com', () => new Response(`limit for ${KEY}`, { status: 429 })],
    ['/subtitles/film-2019/', () => new Response(page('Film', 2019, 'tt1', 'film-2019', [[77, 'Film.2019']]))]]);
  assert.deepEqual([s.status, s.json().subs.length, s.json().notes], [200, 1, [{ src: 'subdl', code: 'busy' }]]);
  const both = await run('/v2/search?t=Film&y=2019&l=fa', [['', () => new Error(KEY)]]);
  assert.deepEqual([both.json().error, both.json().end], ['down', false]);
});

test('an unknown film is an empty answer', async () => {
  const r = await run('/v2/search?t=Nope&y=2019&l=fa', [['api.subdl.com', J({ status: false, error: "can't find movie or tv" })]]);
  assert.deepEqual([r.status, r.json().subs, r.json().notes], [200, [], []]);
});

test('files: zip only, known hosts only, no key in errors', async () => {
  const zip = () => new Response(new Uint8Array([0x50, 0x4b, 3, 4]));
  const a = await run('/v1/file/subdl/11-22', [['dl.subdl.com', zip]]);
  assert.equal(a.status, 200);
  assert.ok(a.asked[0].endsWith(`api_key=${KEY}`));
  assert.equal((await run('/v1/file/subdl/11-22', [['dl.subdl.com', () => new Response(`page ${KEY}`)]])).status, 502);
  const go = (to) => () => new Response(null, { status: 302, headers: { location: to } });
  const ok = await run('/v1/file/subf2m/film/farsi_persian/7', [['subf2m.co', go('https://isubcdn.com/a.zip')], ['isubcdn.com', zip]]);
  assert.equal(ok.status, 200);
  for (const to of ['https://evil.test/a.zip', 'http://isubcdn.com/a.zip', 'https://isubcdn.com.evil.test/a']) {
    const r = await run('/v1/file/subf2m/film/farsi_persian/7', [['subf2m.co', go(to)], ['', zip]]);
    assert.equal(r.status, 502, to);
    assert.equal(r.asked.length, 1);
  }
});

test('no other address works', async () => {
  for (const p of ['/', '/v1', '/v1/search', '/v2/search', '/v1/file/subdl/https:%2F%2Fa', '/v1/file/subdl/1-2-3', '/v1/file/subf2m/..%2Fx/english/1',
    '/v1/file/subf2m/film/klingon/1', '/v1/file/subf2m/film/english/1/x', '/v1/search?t=a&l=fa',
    '/v1/engine/other.exe', '/v1/engine/rvp-engine-20261210.exe/extra', '/v1/engine/..%2Frvp-engine-20261210.exe']) {
    const r = await run(p, [['', () => new Response('x')]]);
    assert.ok(r.status === 404 || r.status === 400, p);
    assert.equal(r.asked.length, 0);
  }
});

test('streams engine package from engine-v1 release', async () => {
  const payload = new Uint8Array([0x4d, 0x5a, 0x90, 0x00]);
  const r = await run('/v1/engine/rvp-engine-20261210.exe', [
    ['github.com/Sajjad-Majdi/rust-video-player/releases/download/engine-v1/rvp-engine-20261210.exe',
      () => new Response(payload, { headers: { 'content-length': String(payload.length) } })],
  ]);
  assert.equal(r.status, 200);
  assert.equal(r.headers.get('content-type'), 'application/octet-stream');
  assert.equal(r.headers.get('content-length'), '4');
  assert.match(r.headers.get('cache-control'), /immutable/);
  const miss = await run('/v1/engine/rvp-engine-20990101.exe', []);
  assert.equal(miss.status, 404);
});

test('limits requests', async () => {
  const r = await run('/v2/search?t=Film&l=fa', [], { PER_IP: { limit: async () => ({ success: false }) } });
  assert.deepEqual([r.status, r.asked.length], [429, 0]);
});

test('an IPv6 address counts with its whole /64', async () => {
  const keys = [];
  const env = { PER_IP: { limit: async ({ key }) => { keys.push(key); return { success: false }; } } };
  const ips = ['2001:db8::1', '2001:db8::ffff:2', '2001:0db8:0000:0000:1:2:3:4', '2001:db8:0:1::1', '::ffff:192.0.2.7', '192.0.2.7'];
  for (const ip of ips) await worker.fetch(new Request('https://w.test/v2/search?t=Film&l=fa', { headers: { 'cf-connecting-ip': ip } }), env, {});
  assert.deepEqual(keys, ['2001:db8:0:0', '2001:db8:0:0', '2001:db8:0:0', '2001:db8:0:1', '192.0.2.7', '192.0.2.7']);
});

test('a fast language does not wait for a slow one, nor a source for the other', async () => {
  const old = globalThis.fetch;
  let free;
  const gate = new Promise((r) => { free = r; });
  globalThis.fetch = async (u) => {
    u = String(u);
    if (u.includes('languages=FA')) return J({ status: true, results: [{ imdb_id: 'tt1', name: 'Film', year: 2019 }], subtitles: [sub()] })();
    await gate;
    return u.includes('subdl') ? J({ status: true, results: [], subtitles: [sub({ url: '/subtitle/7-8.zip' })] })() : new Response('', { status: 404 });
  };
  try {
    const env = { SUBDL_API_KEY: KEY };
    const r = await worker.fetch(new Request('https://w.test/v2/search?t=Film&y=2019&l=en,fa'), env, { waitUntil() {}, exports: { Cached: new Cached({}, env) } });
    const rd = r.body.getReader();
    const line = JSON.parse(new TextDecoder().decode((await rd.read()).value));
    assert.deepEqual(line.subs.map((s) => [s.id, s.lang]), [['11-22', 'fa']]);
    free();
    let rest = '';
    for (let x; !(x = await rd.read()).done;) rest += new TextDecoder().decode(x.value);
    assert.deepEqual(collect(rest).subs.map((s) => [s.id, s.lang]), [['7-8', 'en']]);
    assert.ok(rest.endsWith('{"end":true}\n'));
  } finally {
    globalThis.fetch = old;
  }
});

test('only good answers are kept', async () => {
  const old = globalThis.fetch;
  const ask = async (f) => { globalThis.fetch = f; return new Cached({}, { SUBDL_API_KEY: KEY }).fetch(new Request('https://cached/subdl?t=film&l=fa')); };
  try {
    assert.match((await ask(J({ status: true, results: [], subtitles: [sub()] }))).headers.get('cache-control'), /max-age=21600/);
    const bad = await ask(() => { throw new Error(KEY); });
    assert.deepEqual([bad.status, bad.headers.get('cache-control')], [502, 'no-store']);
  } finally {
    globalThis.fetch = old;
  }
});

const quota = () => {
  const db = new DatabaseSync(':memory:');
  return new Quota({ storage: { sql: { exec: (q, ...a) => { const r = db.prepare(q).all(...a); return { toArray: () => r }; } } } }, {});
};

test('counts the day exactly, per address and in all', () => {
  const o = quota();
  let n = 0;
  while (o.take('d1', 'a', 2)) n++;
  assert.equal(n, 60);
  assert.ok(o.take('d1', 'b', 2));
  for (const w of 'cdefghijklmnopqrstuv') while (o.take('d1', w, 5));
  assert.ok(!o.take('d1', 'new', 5), 'all together');
  assert.ok(o.take('d2', 'a', 2), 'a new day');
});

test('a used up day stops SubDL only', async () => {
  const o = quota();
  const env = { QUOTA: { getByName: () => ({ take: async (d, w, c) => o.take(d, w, c * 100) }) } };
  const routes = [
    ['api.subdl.com', J({ status: true, results: [{ imdb_id: 'tt1', name: 'Film', year: 2019 }], subtitles: [sub()] })],
    ['/subtitles/film-2019/', () => new Response(page('Film', 2019, 'tt1', 'film-2019', [[77, 'Film.2019']]))]];
  const a = await run('/v2/search?t=Film&y=2019&l=fa', routes, env);
  assert.deepEqual(a.json().notes, []);
  const b = await run('/v2/search?t=Film&y=2019&l=fa', routes, env);
  assert.deepEqual([b.json().notes, b.json().subs.map((s) => s.src)], [[{ src: 'subdl', code: 'busy' }], ['subf2m']]);
  assert.ok(!b.asked.some((u) => u.includes('subdl.com')));
  const broken = await run('/v2/search?t=Film&y=2019&l=fa', routes, { QUOTA: { getByName: () => { throw new Error(KEY); } } });
  assert.deepEqual(broken.json().notes, []);
});
