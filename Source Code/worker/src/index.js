// Subtitle search for Rust Video Player: one clean JSON shape for SubDL and subf2m.
//
//   GET /v2/search?t=<title>[&y=<year>][&s=<season>&e=<episode>]&l=fa,en
//       -> one JSON object per line, each sent as soon as it is known:
//          { subs: [{ src, id, lang, names, hi, auto, ep }] }   some results of one language
//          { note: { src, code } }                              a source that did not answer
//          { done: lang }                                       nothing more comes for this language
//          { end: true } or { error: code }                     always the last line
//   GET /v1/file/subdl/<a>-<b>                 -> the zip (only for files SubDL does not hand out without a key)
//   GET /v1/file/subf2m/<slug>/<lang>/<id>     -> the zip
//   GET /v1/engine/rvp-engine-<YYYYMMDD>.exe   -> streamed video engine package from GitHub release engine-v1
//
// Nothing else is accepted, and no address is ever taken from the caller. The SubDL key stays here: SubDL puts it
// into every download address of its answer, so only the numeric file id of an address is passed on.

import { DurableObject, WorkerEntrypoint } from 'cloudflare:workers';

const SUBDL_API = 'https://api.subdl.com/api/v1/subtitles';
const SUBDL_DL = 'https://dl.subdl.com/subtitle/';
const SUBF2M = 'https://subf2m.co';
const SUBF2M_FILES = 'isubcdn.com';
const ENGINE_ORIGIN = 'https://github.com/Sajjad-Majdi/rust-video-player/releases/download/engine-v1/';
const AGENT = 'RustVideoPlayer (subtitle search)';

const FETCH_MS = 8000;
const MAX_PAGE_BYTES = 3 * 1024 * 1024;
const MAX_FILE_BYTES = 8 * 1024 * 1024;
const MAX_LANGS = 4;
const MAX_PER_SOURCE_LANG = 60;
const MAX_NAMES = 12;
// SubDL gives the key 2000 questions a day. One address gets a part of them, all together a little less than all.
const DAY_PER_IP = 120;
const DAY_TOTAL = 1900;

// ISO code -> the language part of a subf2m address.
const SUBF2M_LANGS = {
  fa: ['farsi_persian'], en: ['english'], ar: ['arabic'], tr: ['turkish'], fr: ['french'], de: ['german'],
  es: ['spanish'], it: ['italian'], ru: ['russian'], pt: ['portuguese', 'brazillian-portuguese'], ja: ['japanese'],
  ko: ['korean'], zh: ['chinese-bg-code'], hi: ['hindi'], ur: ['urdu'], ku: ['kurdish'],
};
const SUBF2M_LANG_SET = new Set(Object.values(SUBF2M_LANGS).flat());

const ORDINALS = ['zeroth', 'first', 'second', 'third', 'fourth', 'fifth', 'sixth', 'seventh', 'eighth', 'ninth', 'tenth',
  'eleventh', 'twelfth', 'thirteenth', 'fourteenth', 'fifteenth', 'sixteenth', 'seventeenth', 'eighteenth', 'nineteenth',
  'twentieth', 'twenty-first', 'twenty-second', 'twenty-third', 'twenty-fourth', 'twenty-fifth'];

class Upstream extends Error {
  constructor(code) { super(code); this.code = code; }
}

// The exact count of what went out with the key today (the ratelimit bindings below are only approximate).
export class Quota extends DurableObject {
  constructor(ctx, env) {
    super(ctx, env);
    this.sql = ctx.storage.sql;
    this.sql.exec('CREATE TABLE IF NOT EXISTS used (day TEXT, who TEXT, n INTEGER, PRIMARY KEY (day, who)) WITHOUT ROWID');
  }

  take(day, who, cost) {
    const n = (w) => this.sql.exec('SELECT n FROM used WHERE day = ? AND who = ?', day, w).toArray()[0]?.n || 0;
    if (!n('')) this.sql.exec('DELETE FROM used WHERE day <> ?', day);
    if (n(who) + cost > (Number(this.env?.DAY_PER_IP) || DAY_PER_IP) || n('') + cost > DAY_TOTAL) return false;
    for (const w of [who, '']) {
      this.sql.exec('INSERT INTO used VALUES (?, ?, ?) ON CONFLICT (day, who) DO UPDATE SET n = n + excluded.n', day, w, cost);
    }
    return true;
  }
}

// Throws when today's part is used up. The address itself is not stored, only a hash that is gone the next day.
async function spend(env, who, cost) {
  if (!env.QUOTA) return;
  let ok = true;
  try {
    const day = new Date().toISOString().slice(0, 10);
    const h = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(`${day} ${who} ${env.SUBDL_API_KEY}`));
    const id = [...new Uint8Array(h).slice(0, 12)].map((b) => b.toString(16).padStart(2, '0')).join('');
    ok = await env.QUOTA.getByName('subdl').take(day, id, cost);
  } catch {
    // A counter that does not answer must not stop the search.
  }
  if (!ok) throw new Upstream('busy');
}

// The front door: checks and limits every request, and is itself never cached, so it can send lines as they come.
export default {
  fetch: (request, env, ctx) => guarded(() => route(request, env, ctx)),
};

// The slow and counted parts. Their answers are cached (see wrangler.jsonc), so a repeated search costs no quota.
export class Cached extends WorkerEntrypoint {
  fetch(request) {
    return guarded(() => part(request, this.env));
  }
}

async function guarded(job) {
  try {
    return await job();
  } catch (e) {
    // Never the message of an unknown error: a failed fetch can name its address, and that holds the key.
    return fail(502, codeOf(e));
  }
}

async function route(request, env, ctx) {
  const who = caller(request);
  if (!(await allowed(who, env))) return fail(429, 'busy', { 'retry-after': '20' });
  if (request.method !== 'GET') return fail(405, 'method');
  const url = new URL(request.url);
  const p = url.pathname.split('/').slice(1);
  const inner = (path) => ctx.exports.Cached.fetch(new Request(`https://cached${path}`, { headers: { 'x-who': who } }));
  if (p[0] === 'v2' && p[1] === 'search' && p.length === 2) {
    const q = readQuery(url.searchParams);
    return q ? lines(ctx, (send) => search(q, inner, send)) : fail(400, 'bad_request');
  }
  if (p[0] === 'v1' && p[1] === 'engine' && p.length === 3 && /^rvp-engine-\d{8}\.exe$/.test(p[2])) {
    return engineFile(p[2]);
  }
  if (p[0] !== 'v1' || p[1] !== 'file') return fail(404, 'not_found');
  const subdl = p[2] === 'subdl' && p.length === 4 && /^\d{1,12}-\d{1,12}$/.test(p[3]);
  const subf2m = p[2] === 'subf2m' && p.length === 6 && isSlug(p[3]) && SUBF2M_LANG_SET.has(p[4]) && /^\d{1,12}$/.test(p[5]);
  return subdl || subf2m ? inner(`/file/${p.slice(2).join('/')}`) : fail(404, 'not_found');
}

async function part(request, env) {
  const url = new URL(request.url);
  const p = url.pathname.split('/').slice(1);
  if (p[0] === 'subdl') {
    const r = await searchSubdl(readQuery(url.searchParams), env, request.headers.get('x-who') || 'none');
    return kept(r, r.subs.length ? 6 * 3600 : 3600);
  }
  if (p[0] === 'subf2m') {
    const page = await openPage(p[1], p[2]);
    return kept(page, page ? 6 * 3600 : 3600);
  }
  return p[1] === 'subdl' ? subdlFile(p[2], env, request.headers.get('x-who') || 'none') : subf2mFile(p[2], p[3], p[4]);
}

const kept = (o, age) => new Response(JSON.stringify(o), {
  headers: { 'content-type': 'application/json; charset=utf-8', 'cache-control': `public, max-age=${age}` },
});

function lines(ctx, job) {
  const { readable, writable } = new TransformStream();
  const w = writable.getWriter();
  const enc = new TextEncoder();
  // A player that went away must not turn into an unhandled error.
  const send = (o) => w.write(enc.encode(`${JSON.stringify(o)}\n`)).catch(() => {});
  ctx.waitUntil(job(send).catch((e) => send({ error: codeOf(e) })).then(() => w.close()).catch(() => {}));
  return new Response(readable, {
    headers: { 'content-type': 'application/x-ndjson; charset=utf-8', 'cache-control': 'no-store, no-transform' },
  });
}

function caller(request) {
  const ip = request.headers.get('cf-connecting-ip') || 'none';
  if (!ip.includes(':')) return ip;
  // An IPv4 address written as IPv6 counts as itself.
  if (ip.includes('.')) return ip.slice(ip.lastIndexOf(':') + 1);
  // One home has a whole /64 of IPv6 addresses: the first four groups, with '::' written out.
  const [head, tail] = ip.toLowerCase().split('::');
  const groups = head ? head.split(':') : [];
  if (tail !== undefined) {
    const rest = tail ? tail.split(':') : [];
    while (groups.length + rest.length < 8) groups.push('0');
    groups.push(...rest);
  }
  return groups.slice(0, 4).map((g) => parseInt(g, 16).toString(16)).join(':');
}

async function allowed(who, env) {
  if (env.PER_IP && !(await env.PER_IP.limit({ key: who })).success) return false;
  return !env.TOTAL || (await env.TOTAL.limit({ key: 'all' })).success;
}

export function readQuery(sp) {
  const title = (sp.get('t') || '').replace(/\s+/g, ' ').trim();
  if (!title || title.length > 120) return null;
  const num = (k, lo, hi) => {
    const raw = sp.get(k);
    if (raw === null || raw === '') return null;
    const n = /^\d{1,4}$/.test(raw) ? Number(raw) : NaN;
    return n >= lo && n <= hi ? n : undefined;
  };
  const year = num('y', 1888, 2100), season = num('s', 0, 99), episode = num('e', 0, 1999);
  if (year === undefined || season === undefined || episode === undefined) return null;
  const langs = [...new Set((sp.get('l') || '').toLowerCase().split(',').filter(Boolean))];
  if (!langs.length || langs.length > MAX_LANGS || langs.some((l) => !/^[a-z]{2}$/.test(l))) return null;
  return { title, year, season, episode: season === null ? null : episode, langs };
}

// ---------------------------------------------------------------- search

async function search(q, inner, send) {
  const ask = async (path) => {
    const r = await inner(path);
    const d = await r.json();
    if (r.status !== 200) throw new Upstream(d?.error || 'down');
    return d;
  };
  const subdl = q.langs.map((l) => ask(`/subdl?${writeQuery(q, l)}`));
  const page = (slug, path) => ask(`/subf2m/${slug}/${path}`);

  const notes = new Map();
  let answered = 0;
  const tell = (src, e) => {
    if (notes.has(src)) return undefined;
    notes.set(src, codeOf(e));
    return send({ note: { src, code: codeOf(e) } });
  };

  // Which film it is, from the first language that knows.
  const film = Promise.all(subdl.map((p) => p.then((r) => r.film, () => null))).then((all) => {
    const known = all.filter(Boolean);
    return known.length ? { ...known[0], hints: known.flatMap((f) => f.hints) } : null;
  });
  const slug = findSlug(q, film, page);
  slug.catch(() => {});

  await Promise.all(q.langs.map(async (lang, i) => {
    const one = subdl[i].then(async (r) => {
      answered++;
      if (r.subs.length) await send({ subs: r.subs });
    }).catch((e) => tell('subdl', e));
    const two = slug.then((s) => (s ? subf2mSubs(q, s, lang, page) : [])).then(async (subs) => {
      answered++;
      if (subs.length) await send({ subs });
    }).catch((e) => tell('subf2m', e));
    await Promise.all([one, two]);
    await send({ done: lang });
  }));
  await send(answered ? { end: true } : { error: [...notes.values()].includes('busy') ? 'busy' : 'down' });
}

function writeQuery(q, lang) {
  const p = new URLSearchParams({ t: q.title.toLowerCase(), l: lang });
  if (q.year !== null) p.set('y', q.year);
  if (q.season !== null) p.set('s', q.season);
  if (q.episode !== null) p.set('e', q.episode);
  return p;
}

const codeOf = (e) => (e instanceof Upstream ? e.code : 'down');

async function searchSubdl(q, env, who) {
  const key = (env.SUBDL_API_KEY || '').trim();
  if (!key) throw new Upstream('off');
  const ask = async (lang, page, withYear) => {
    const p = new URLSearchParams({
      api_key: key, client: 'custom_integration', film_name: q.title, type: q.season === null ? 'movie' : 'tv',
      languages: lang.toUpperCase(), subs_per_page: '30', releases: '1', page: String(page),
    });
    if (withYear && q.year !== null) p.set('year', String(q.year));
    if (q.season !== null) p.set('season_number', String(q.season));
    if (q.episode !== null) p.set('episode_number', String(q.episode));
    const r = await get(`${SUBDL_API}?${p}`, { accept: 'application/json' });
    if (r.status === 429) throw new Upstream('busy');
    if (r.status === 401 || r.status === 403) throw new Upstream('denied');
    if (r.status !== 200 && r.status !== 404) throw new Upstream('down');
    let d;
    try { d = JSON.parse(await textOf(r)); } catch { throw new Upstream('down'); }
    if (d.status === false) {
      const why = String(d.error || d.message || '');
      if (/limit|quota|too many/i.test(why)) throw new Upstream('busy');
      if (/api.?key|unauthor/i.test(why)) throw new Upstream('denied');
      return null; // "can't find movie or tv"
    }
    return d;
  };

  // The year in a file name is often one off, and for a series it may be the year of the season: a search
  // without it is the second try, and a film must still land within a year.
  const lang = q.langs[0];
  await spend(env, who, 1);
  let withYear = true;
  let first = await ask(lang, 1, true);
  if (!first && q.year !== null) {
    withYear = false;
    await spend(env, who, 1);
    first = await ask(lang, 1, false);
    const y = Number(first?.results?.[0]?.year);
    if (first && y && q.season === null && Math.abs(y - q.year) > 1) first = null;
  }
  if (!first) return { film: null, subs: [] };
  const second = Number(first.totalPages) > 1 ? await spend(env, who, 1).then(() => ask(lang, 2, withYear)).catch(() => null) : null;

  const r0 = first.results?.[0];
  const film = r0 ? { imdb: /^tt\d+$/.test(r0.imdb_id || '') ? r0.imdb_id : null, name: String(r0.name || ''), year: Number(r0.year) || null, hints: [] } : null;
  const subs = [];
  const seen = new Set();
  for (const d of [first, second]) {
    for (const s of Array.isArray(d?.subtitles) ? d.subtitles : []) {
      const hint = film && slugHint(String(s.name || ''));
      if (hint) film.hints.push(hint);
      const one = subdlSub(s, lang, q);
      if (one && !seen.has(one.id)) { seen.add(one.id); subs.push(one); }
    }
  }
  return { film, subs };
}

export function subdlSub(s, lang, q) {
  // Only .zip files can be fetched, and only the two numbers of the address go out (the rest holds the key).
  const m = /\/subtitle\/(\d{1,12}-\d{1,12})\.zip(?:\?|$)/.exec(String(s.url || ''));
  if (!m) return null;
  const from = Number(s.episode_from) || Number(s.episode) || 0;
  const to = Math.max(Number(s.episode_end) || 0, from);
  if (q.season !== null && Number(s.season) > 0 && Number(s.season) !== q.season) return null;
  if (q.episode !== null && from > 0 && (q.episode < from || q.episode > to)) return null;
  const names = cleanNames([...(Array.isArray(s.releases) ? s.releases : []), s.release_name]);
  if (!names.length) return null;
  return {
    src: 'subdl', id: m[1], lang, names, hi: s.hi === true || s.hi === 1,
    auto: /subdl ai/i.test(String(s.author || '')), ep: from > 0 ? [from, to] : null,
  };
}

// SubDL took many subtitles over from the older site, with its film address in the file name.
export function slugHint(name) {
  const m = /^SUBDL(?:\.com)?::(.+)\.(?:zip|rar)$/i.exec(name) || /^(.+[-_](?:farsi_persian|english|arabic)-\d{5,9})\.(?:zip|rar)$/i.exec(name);
  if (!m) return null;
  let s = m[1].toLowerCase().replace(/[.\s]+/g, '-').replace(/-?\d{5,9}$/, '');
  s = s.replace(/[-_](?:farsi_persian|brazillian-portuguese|chinese-bg-code|english|arabic|turkish|french|german|spanish|italian|russian|portuguese|japanese|korean|hindi|urdu|kurdish)$/, '');
  return isSlug(s) ? s : null;
}

const isSlug = (s) => /^[a-z0-9]+(?:-[a-z0-9]+)*$/.test(s) && s.length <= 100;

export function slugOf(title) {
  return title.normalize('NFKD').replace(/[̀-ͯ'’`]/g, '').toLowerCase().replace(/&/g, ' and ')
    .replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '').slice(0, 80);
}

export function guessSlugs(q, name = q.title) {
  const base = slugOf(name);
  if (!isSlug(base)) return [];
  if (q.season !== null) return q.season > 0 && ORDINALS[q.season] ? [`${base}-${ORDINALS[q.season]}-season`] : [];
  return q.year !== null ? [`${base}-${q.year}`, base] : [base];
}

// The address of the film on subf2m, or null when it is not there.
async function findSlug(q, film, page) {
  const langs = q.langs.filter((l) => SUBF2M_LANGS[l]);
  if (!langs.length) return null;
  const path = SUBF2M_LANGS[langs[0]][0];
  const tried = guessSlugs(q);
  let failed = null;
  const open = (slug) => page(slug, path).then((p) => (failed = null, p), (e) => { failed = e; return null; });
  const pages = (await Promise.all(tried.map(open))).filter(Boolean);
  // Title and year of a film are proof enough to go on at once; the rest waits until SubDL has said which one it is.
  const sure = q.season === null && q.year !== null && pages.find((p) => p.year && samePicture(p, q, null));
  if (sure) return sure.slug;
  const f = await film;
  const good = pages.find((p) => samePicture(p, q, f));
  if (good) return good.slug;
  if (f) {
    // Most common address among the older file names first, then SubDL's own title.
    const count = new Map();
    for (const h of f.hints) count.set(h, (count.get(h) || 0) + 1);
    const more = [...count].sort((a, b) => b[1] - a[1]).map((x) => x[0]);
    more.push(...guessSlugs({ ...q, year: f.year ?? q.year }, f.name));
    for (const slug of [...new Set(more)].filter((s) => !tried.includes(s)).slice(0, 2)) {
      const p = await open(slug);
      if (p && samePicture(p, q, f)) return p.slug;
    }
  }
  if (failed) throw failed;
  return null;
}

async function subf2mSubs(q, slug, lang, page) {
  const out = [];
  let failed = null;
  const pages = await Promise.all((SUBF2M_LANGS[lang] || []).map((path) => page(slug, path).catch((e) => { failed = e; return null; })));
  for (const p of pages) {
    if (!p) continue;
    let n = 0;
    for (const it of p.items) {
      if (n >= MAX_PER_SOURCE_LANG) break;
      if (q.episode !== null && !episodeFits(it.names, q.season, q.episode)) continue;
      out.push({ src: 'subf2m', id: `${p.slug}/${p.path}/${it.id}`, lang, names: it.names, hi: false, auto: false, ep: null });
      n++;
    }
  }
  if (failed && !out.length) throw failed;
  return out;
}

async function openPage(slug, path) {
  const r = await get(`${SUBF2M}/subtitles/${slug}/${path}`, { accept: 'text/html' });
  if (r.status === 404) return null;
  if (r.status === 429) throw new Upstream('busy');
  if (r.status === 403 || r.status === 503) throw new Upstream('denied');
  if (r.status !== 200) throw new Upstream('down');
  return { slug, path, ...parsePage(await textOf(r), slug, path) };
}

export function parsePage(html, slug, path) {
  const title = unescapeHtml((/<h2>\s*([^<]+)/.exec(html) || [])[1] || '').trim();
  // A page that no longer looks like this one must not pass as "no subtitles".
  if (!title) throw new Upstream('changed');
  const imdb = (/imdb\.com\/title\/(tt\d+)/.exec(html) || [])[1] || null;
  const year = Number((/Year:\s*<\/strong>\s*(\d{4})/.exec(html) || [])[1]) || null;
  const items = [];
  const seen = new Set();
  const link = new RegExp(`/subtitles/${slug}/${path}/(\\d{1,12})['"]`);
  for (const part of html.split(/<li\s+class=['"]item/).slice(1)) {
    const id = (link.exec(part) || [])[1];
    if (!id || seen.has(id)) continue;
    const list = (/class=['"]scrolllist['"]>([\s\S]*?)<\/ul>/.exec(part) || [])[1] || '';
    const names = cleanNames([...list.matchAll(/<li>([\s\S]*?)<\/li>/g)].map((m) => unescapeHtml(m[1].replace(/<[^>]*>/g, ''))));
    if (!names.length) continue;
    seen.add(id);
    items.push({ id, names });
  }
  return { title, imdb, year, items };
}

// Two films can share a name (Parasite 1982 and 2019), so the page must prove it is the right one.
export function samePicture(page, q, film) {
  if (film?.imdb && page.imdb) return film.imdb === page.imdb;
  const plain = (s) => slugOf(s.replace(/\(.*?\)/g, ' '));
  if (q.season !== null) return plain(page.title).startsWith(plain(film?.name || q.title));
  const year = film?.year || q.year;
  if (year && page.year && Math.abs(year - page.year) > 1) return false;
  return [q.title, film?.name].some((t) => t && plain(t) === plain(page.title));
}

// A name that tells another season or episode is out; a name that tells nothing (a season pack) stays.
export function episodeFits(names, season, episode) {
  let told = false;
  for (const n of names) {
    const m = /\bs(\d{1,2})[ ._-]*e(\d{1,3})(?:[ ._]*(?:-|to|e)[ ._-]*e?(\d{2,3})(?![\dp]))?/i.exec(n) || /(?<!\d)(\d{1,2})x(?!26[456])(\d{2,3})\b/i.exec(n);
    if (m) {
      told = true;
      const from = Number(m[2]), to = Math.max(Number(m[3]) || 0, from);
      if (Number(m[1]) === season && episode >= from && episode <= to) return true;
      continue;
    }
    const e = /\b(?:e|ep|episode)[ ._-]*(\d{1,3})\b/i.exec(n);
    if (e) {
      told = true;
      if (Number(e[1]) === episode) return true;
      continue;
    }
    return true;
  }
  return !told;
}

function cleanNames(list) {
  const out = [];
  const seen = new Set();
  for (const raw of list) {
    const n = typeof raw === 'string' ? raw.replace(/[\u0000-\u001f\u007f\s]+/g, ' ').trim().slice(0, 200) : '';
    const k = n.toLowerCase();
    if (!n || seen.has(k)) continue;
    seen.add(k);
    out.push(n);
    if (out.length >= MAX_NAMES) break;
  }
  return out;
}

const safeChar = (n) => (n > 31 && n <= 0x10ffff && !(n >= 0xd800 && n <= 0xdfff) ? String.fromCodePoint(n) : ' ');

function unescapeHtml(s) {
  return s.replace(/&#(\d{1,7});/g, (_, d) => safeChar(Number(d))).replace(/&#x([0-9a-f]{1,6});/gi, (_, d) => safeChar(parseInt(d, 16)))
    .replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&quot;/g, '"').replace(/&apos;/g, "'").replace(/&nbsp;/g, ' ').replace(/&amp;/g, '&');
}

// ---------------------------------------------------------------- files

async function subdlFile(id, env, who) {
  const key = (env.SUBDL_API_KEY || '').trim();
  if (!key) throw new Upstream('off');
  await spend(env, who, 1);
  return zipAnswer(await get(`${SUBDL_DL}${id}.zip?api_key=${encodeURIComponent(key)}`));
}

async function subf2mFile(slug, path, id) {
  const r = await get(`${SUBF2M}/subtitles/${slug}/${path}/${id}/download`);
  const to = r.headers.get('location');
  if (r.status === 404) return fail(404, 'not_found');
  if (r.status < 300 || r.status > 399 || !to) throw new Upstream(r.status === 429 ? 'busy' : r.status === 403 ? 'denied' : 'changed');
  const u = new URL(to, SUBF2M);
  if (u.protocol !== 'https:' || !(u.hostname === SUBF2M_FILES || u.hostname.endsWith(`.${SUBF2M_FILES}`))) throw new Upstream('changed');
  return zipAnswer(await get(u.href));
}

async function zipAnswer(r) {
  if (r.status === 404) return fail(404, 'not_found');
  if (r.status === 429) throw new Upstream('busy');
  if (r.status !== 200) throw new Upstream(r.status === 403 ? 'denied' : 'down');
  const body = await bytesOf(r, MAX_FILE_BYTES);
  // Only an archive goes out: an error page could hold anything.
  if (body[0] !== 0x50 || body[1] !== 0x4b) throw new Upstream('format');
  return new Response(body, { headers: { 'content-type': 'application/zip', 'cache-control': 'public, max-age=2592000' } });
}

async function engineFile(name) {
  let r;
  try {
    r = await fetch(`${ENGINE_ORIGIN}${name}`, { headers: { 'user-agent': AGENT }, redirect: 'follow' });
  } catch {
    throw new Upstream('down');
  }
  if (r.status === 404) return fail(404, 'not_found');
  if (r.status === 429) throw new Upstream('busy');
  if (r.status !== 200) throw new Upstream('down');
  const headers = {
    'content-type': 'application/octet-stream',
    'content-disposition': `attachment; filename="${name}"`,
    'cache-control': 'public, max-age=31536000, immutable',
  };
  const len = r.headers.get('content-length');
  if (len) headers['content-length'] = len;
  return new Response(r.body, { headers });
}

// ---------------------------------------------------------------- small helpers

async function get(url, headers = {}) {
  try {
    return await fetch(url, { headers: { 'user-agent': AGENT, ...headers }, redirect: 'manual', signal: AbortSignal.timeout(FETCH_MS) });
  } catch {
    throw new Upstream('down');
  }
}

async function bytesOf(r, max) {
  const parts = [];
  let n = 0;
  try {
    for await (const c of r.body || []) {
      n += c.length;
      if (n > max) throw new Upstream('too_large');
      parts.push(c);
    }
  } catch (e) {
    throw e instanceof Upstream ? e : new Upstream('down');
  }
  const out = new Uint8Array(n);
  let at = 0;
  for (const c of parts) { out.set(c, at); at += c.length; }
  return out;
}

const textOf = async (r) => new TextDecoder().decode(await bytesOf(r, MAX_PAGE_BYTES));

function fail(status, code, extra = {}) {
  return new Response(JSON.stringify({ v: 1, error: code }), {
    status, headers: { 'content-type': 'application/json; charset=utf-8', 'cache-control': 'no-store', ...extra },
  });
}
