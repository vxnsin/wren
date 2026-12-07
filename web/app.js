'use strict';

const root = document.getElementById('app');
const local = {
  get(k) { try { return localStorage.getItem(k); } catch { return null; } },
  set(k, v) { try { v == null ? localStorage.removeItem(k) : localStorage.setItem(k, v); } catch { /* private mode */ } },
};

let token = local.get('wren.token');
let me = null;
let counts = {};
const view = { category: 'inbox', q: '', messages: [], offset: 0, done: false, open: null, images: false, loading: false, sel: new Set(), anchor: null, selecting: false };

// ---------- helpers ----------

function h(tag, attrs, ...children) {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs || {})) {
    if (v == null || v === false) continue;
    if (k === 'class') el.className = v;
    else if (k.startsWith('on') && typeof v === 'function') el.addEventListener(k.slice(2), v);
    else if (k === 'value') el.value = v;
    else if (k === 'checked') el.checked = !!v;
    else el.setAttribute(k, v === true ? '' : v);
  }
  for (const c of children.flat(Infinity)) {
    if (c == null || c === false) continue;
    el.append(c instanceof Node ? c : document.createTextNode(String(c)));
  }
  return el;
}

function put(el, ...children) {
  el.replaceChildren(...children.flat(Infinity).filter((c) => c != null && c !== false));
}

const ICONS = {
  inbox: 'M3 13h5l2 3h4l2-3h5|M5.5 5h13l2.5 8v6H3v-6z',
  newsletters: 'M4 5h13v14H6a2 2 0 0 1-2-2z|M17 9h3v8a2 2 0 0 1-2 2|M8 9h5|M8 13h5|M8 16h3',
  notifications: 'M6 16v-5a6 6 0 0 1 12 0v5l2 2H4z|M10 21a2 2 0 0 0 4 0',
  starred: 'M12 3l2.8 5.7 6.2.9-4.5 4.4 1 6.2L12 17.3l-5.5 2.9 1-6.2L3 9.6l6.2-.9z',
  sent: 'M21 3L10 14|M21 3l-7 18-4-7-7-4z',
  spam: 'M12 3l8 3v6c0 5-3.5 8-8 9-4.5-1-8-4-8-9V6z|M12 8v5|M12 16h.01',
  trash: 'M4 7h16|M9 7V4h6v3|M6 7l1 13h10l1-13',
  tag: 'M3 12V4h8l10 10-8 8z|M7.5 7.5h.01',
  settings: 'M4 6h9|M17 6h3|M15 4v4|M4 12h3|M11 12h9|M9 10v4|M4 18h11|M19 18h1|M17 16v4',
  users: 'M16 20v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2|M9 11a4 4 0 1 0 0-8 4 4 0 0 0 0 8z|M22 20v-2a4 4 0 0 0-3-3.9|M16 3.1a4 4 0 0 1 0 7.8',
  globe: 'M12 21a9 9 0 1 0 0-18 9 9 0 0 0 0 18z|M3 12h18|M12 3a14 14 0 0 1 0 18|M12 3a14 14 0 0 0 0 18',
  relay: 'M16 3l4 4-4 4|M20 7H4|M8 21l-4-4 4-4|M4 17h16',
  webhook: 'M10 13a5 5 0 0 0 7.5.5l3-3a5 5 0 0 0-7-7l-1.7 1.7|M14 11a5 5 0 0 0-7.5-.5l-3 3a5 5 0 0 0 7 7l1.7-1.7',
  queue: 'M12 21a9 9 0 1 0 0-18 9 9 0 0 0 0 18z|M12 7v5l3 2',
  overview: 'M4 20V10|M10 20V4|M16 20v-7|M22 20H2',
  compose: 'M4 20h4L19 9l-4-4L4 16z|M14 6l4 4',
  search: 'M11 18a7 7 0 1 0 0-14 7 7 0 0 0 0 14z|M21 21l-5-5',
  logout: 'M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4|M16 17l5-5-5-5|M21 12H9',
  reply: 'M9 17l-5-5 5-5|M4 12h11a5 5 0 0 1 5 5v2',
  forward: 'M15 17l5-5-5-5|M20 12H9a5 5 0 0 0-5 5v2',
  clip: 'M21 11l-8.5 8.5a5 5 0 0 1-7-7L14 4a3.5 3.5 0 0 1 5 5l-8.5 8.5a2 2 0 0 1-3-3L15 7',
  download: 'M12 3v12|M7 10l5 5 5-5|M4 21h16',
  image: 'M4 4h16v16H4z|M4 16l5-5 5 5|M14 14l2-2 4 4|M15 8h.01',
  check: 'M5 12l5 5 9-10',
  select: 'M4 4h16v16H4z|M8 12l3 3 5-6',
  alert: 'M12 3l10 18H2z|M12 10v4|M12 17.5v.5',
  x: 'M6 6l12 12|M18 6L6 18',
  refresh: 'M20 12a8 8 0 1 1-2.3-5.7L20 8|M20 3v5h-5',
  menu: 'M4 6h16|M4 12h16|M4 18h16',
  back: 'M15 18l-6-6 6-6',
  copy: 'M8 8h12v12H8z|M4 16V4h12',
  mail: 'M3 5h18v14H3z|M3 6l9 7 9-7',
  moon: 'M20 14.5A8 8 0 1 1 9.5 4a6.5 6.5 0 0 0 10.5 10.5z',
  unsub: 'M3 5h18v7|M3 6l9 7 9-7|M3 5v14h10|M17 17l4 4|M21 17l-4 4',
  block: 'M12 21a9 9 0 1 0 0-18 9 9 0 0 0 0 18z|M5.6 5.6l12.8 12.8',
  key: 'M7 15a4 4 0 1 1 3.9-5H21v3h-2v3h-3v-3h-5.1A4 4 0 0 1 7 15z',
  unread: 'M3 5h18v14H3z|M3 6l9 7 9-7|M19 3h.01',
  plus: 'M12 5v14|M5 12h14',
};

function icon(name) {
  const ns = 'http://www.w3.org/2000/svg';
  const svg = document.createElementNS(ns, 'svg');
  svg.setAttribute('viewBox', '0 0 24 24');
  svg.setAttribute('class', 'i');
  svg.setAttribute('aria-hidden', 'true');
  for (const d of (ICONS[name] || ICONS.tag).split('|')) {
    const p = document.createElementNS(ns, 'path');
    p.setAttribute('d', d);
    svg.append(p);
  }
  return svg;
}

// Fixed markup only, never user data.
const BIRD = {
  tail: '<path class="tail" d="M22 50 L6 14 Q5 10 9 11 L19 15 Q24 17 26 22 L32 40 Z" fill="url(#bg)"/>',
  body: '<path d="M18 52 C18 36 32 26 48 28 C54 28.8 58 31 61 34 C62 22 70 16 78 18 C85 19.5 89 25 89 31 C89 46 78 66 52 68 C32 69.5 18 64 18 52 Z" fill="url(#bg)"/>',
  beak: '<path d="M88 26 L99 29.5 L88 33 Z" fill="#f59e0b"/>',
  eye: '<circle class="eye" cx="79" cy="26" r="3.2" fill="#1c1917"/>',
  closed: '<path d="M75 26 q4 3.5 8 0" fill="none" stroke="#1c1917" stroke-width="2.4" stroke-linecap="round"/>',
  wing: '<path d="M34 48 C42 40 54 40 62 46" fill="none" stroke="#fff" stroke-opacity=".55" stroke-width="3.5" stroke-linecap="round"/><path d="M38 56 C46 50 56 50 63 54" fill="none" stroke="#fff" stroke-opacity=".35" stroke-width="3.5" stroke-linecap="round"/>',
  legs: '<path d="M44 68 L41 79 M56 67 L58 79 M36 79 H46 M53 79 H63" fill="none" stroke="#a8a29e" stroke-width="3" stroke-linecap="round"/>',
};
const BIRDS = {
  sit: BIRD.tail + BIRD.body + BIRD.beak + BIRD.eye + BIRD.wing + BIRD.legs,
  sleep: BIRD.tail + BIRD.body + BIRD.beak + BIRD.closed + BIRD.wing + BIRD.legs +
    '<g class="zz" fill="none" stroke="#a8a29e" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><path d="M92 8h8l-8 9h8"/><path d="M104 -4h5l-5 6h5"/></g>',
  search: BIRD.tail + BIRD.body + BIRD.beak + BIRD.eye + BIRD.wing + BIRD.legs +
    '<g class="glass" fill="none" stroke="#a8a29e" stroke-width="3" stroke-linecap="round"><circle cx="104" cy="44" r="9" fill="rgba(255,255,255,.12)"/><path d="M97 51 L89 60"/></g>',
  // An opened envelope, the letter peeking out, waiting to be read.
  letter: BIRD.tail + BIRD.body + BIRD.beak + BIRD.eye + BIRD.wing + BIRD.legs +
    '<g class="prop"><path d="M106 80 a3 3 0 0 1 -3 -3 V56 L124 41 L145 56 V77 a3 3 0 0 1 -3 3 z" fill="#78716c" stroke="#a8a29e" stroke-width="2" stroke-linejoin="round"/>' +
    '<g class="sheet"><rect x="110" y="34" width="28" height="40" rx="2" fill="#fff"/>' +
    '<path d="M115 41 h18 M115 46.5 h18 M115 52 h11" stroke="#a8a29e" stroke-width="2" stroke-linecap="round"/></g>' +
    '<path d="M103 56 L124 70 L145 56 V77 a3 3 0 0 1 -3 3 H106 a3 3 0 0 1 -3 -3 Z" fill="#e7e5e4" stroke="#a8a29e" stroke-width="2" stroke-linejoin="round"/>' +
    '<path d="M103 79 L119 66.5 M145 79 L129 66.5" stroke="#a8a29e" stroke-width="1.6" stroke-linecap="round"/>' +
    '<circle cx="124" cy="70" r="3.6" fill="#ea580c"/>' +
    '<path d="M86 81 h62" stroke="#a8a29e" stroke-opacity=".35" stroke-width="2.4" stroke-linecap="round"/></g>',
  // Flying: no legs, the wing (with its two stripes) lifted.
  fly: '<g transform="rotate(-8 55 45)">' + BIRD.tail + BIRD.body + BIRD.beak + BIRD.eye +
    '<g class="flap"><path d="M34 44 C36 22 52 6 72 6 C63 17 59 30 57 44 Z" fill="url(#bg)"/>' +
    '<path d="M43 36 C48 25 56 17 65 13" fill="none" stroke="#fff" stroke-opacity=".55" stroke-width="3.5" stroke-linecap="round"/>' +
    '<path d="M48 41 C52 33 57 27 62 24" fill="none" stroke="#fff" stroke-opacity=".35" stroke-width="3.5" stroke-linecap="round"/></g></g>' +
    '<path d="M2 70 h14 M8 80 h18" fill="none" stroke="#a8a29e" stroke-opacity=".5" stroke-width="2.4" stroke-linecap="round"/>',
  star: BIRD.tail + BIRD.body + BIRD.beak + '<circle class="eye" cx="80" cy="24.5" r="3.2" fill="#1c1917"/>' + BIRD.wing + BIRD.legs +
    '<g class="prop"><path d="M104 -6 l3.2 6.6 7.2 1 -5.2 5 1.2 7.2 -6.4 -3.4 -6.4 3.4 1.2 -7.2 -5.2 -5 7.2 -1z" fill="#fbbf24"/>' +
    '<path d="M118 -4 l3 -3 M120 8 h4 M90 -6 l-3 -3" stroke="#fbbf24" stroke-width="2" stroke-linecap="round"/></g>',
  // Empty mailbox, flag down, a cobweb; the wren whistles.
  read: BIRD.tail + BIRD.body + BIRD.beak + BIRD.eye + BIRD.wing + BIRD.legs +
    '<g class="notes" fill="#a8a29e"><circle cx="104" cy="14" r="2.6"/><path d="M106.4 14 V3 l5 2" fill="none" stroke="#a8a29e" stroke-width="1.8" stroke-linecap="round"/>' +
    '<circle cx="114" cy="4" r="2.2"/><path d="M116 4 V-5 l4 1.6" fill="none" stroke="#a8a29e" stroke-width="1.6" stroke-linecap="round"/></g>' +
    '<g class="prop"><rect x="123" y="52" width="6" height="28" rx="1.5" fill="#78716c"/>' +
    '<path d="M108 54 V42 a11 11 0 0 1 11 -11 h14 a11 11 0 0 1 11 11 V54 z" fill="#a8a29e"/>' +
    '<path d="M108 54 V42 a11 11 0 0 1 11 -11" fill="none" stroke="#78716c" stroke-width="2"/>' +
    '<path d="M144 40 v12 h4 v-12 z" fill="#ea580c"/>' +
    '<path d="M131 31 l6 7 M134 31 l2 9 M131 35 l7 2 M131 33 q3 1 4 4" fill="none" stroke="#f5f2ee" stroke-opacity=".55" stroke-width=".9"/>' +
    '<path d="M86 80 h62" stroke="#a8a29e" stroke-opacity=".35" stroke-width="2.4" stroke-linecap="round"/></g>',
  // The bell lies upside down and something is growing in it.
  bell: BIRD.tail + BIRD.body + BIRD.beak + BIRD.eye + BIRD.wing + BIRD.legs +
    '<g class="prop"><path d="M106 56 h30 l-4 5 v11 a11 11 0 0 1 -22 0 v-11 z" fill="#fbbf24"/>' +
    '<path d="M106 56 h30" stroke="#d97706" stroke-width="2" stroke-linecap="round"/>' +
    '<path d="M117 80 h8" stroke="#d97706" stroke-width="3" stroke-linecap="round"/></g>' +
    '<g class="sprout"><path d="M121 56 v-14" fill="none" stroke="#16a34a" stroke-width="2.4" stroke-linecap="round"/>' +
    '<path d="M121 48 q-9 -1 -11 -9 q9 0 11 9 z" fill="#22c55e"/><path d="M121 44 q8 -3 10 -11 q-9 2 -10 11 z" fill="#16a34a"/></g>',
  plane: BIRD.tail + BIRD.body + BIRD.beak + '<circle class="eye" cx="80" cy="24.5" r="3.2" fill="#1c1917"/>' + BIRD.wing + BIRD.legs +
    '<g class="prop plane"><path d="M100 4 l24 -10 -8 24 -5 -8 z" fill="#f5f2ee" stroke="#a8a29e" stroke-width="2" stroke-linejoin="round"/><path d="M111 10 l13 -16" stroke="#a8a29e" stroke-width="2"/></g>' +
    '<path d="M86 18 q6 -6 12 -10" fill="none" stroke="#a8a29e" stroke-width="2" stroke-dasharray="2 4" stroke-linecap="round"/>',
  // An empty, tipped-over tin with crumbs; the wren is full.
  shield: BIRD.tail + BIRD.body + BIRD.beak + BIRD.wing + BIRD.legs +
    '<path d="M75 27.5 q4 -4.5 8 0" fill="none" stroke="#1c1917" stroke-width="2.4" stroke-linecap="round"/>' +
    '<path d="M68 38 q3 2 6 0" fill="none" stroke="#fde68a" stroke-opacity=".7" stroke-width="2" stroke-linecap="round"/>' +
    '<g class="prop"><rect x="102" y="60" width="34" height="20" rx="4" fill="#a8a29e"/>' +
    '<rect x="102" y="65" width="34" height="10" fill="#ea580c" fill-opacity=".85"/>' +
    '<path d="M106 60 v20 M132 60 v20" stroke="#78716c" stroke-width="1.6"/>' +
    '<ellipse cx="136" cy="70" rx="3" ry="10" fill="#78716c"/>' +
    '<path d="M137 61 q12 -4 10 -16 q-1 -4 -5 -3" fill="none" stroke="#a8a29e" stroke-width="2.4" stroke-linecap="round"/>' +
    '<circle cx="144" cy="79" r="1.6" fill="#d6a46a"/><circle cx="96" cy="79" r="1.3" fill="#d6a46a"/><circle cx="91" cy="80" r="1.8" fill="#d6a46a"/>' +
    '<path d="M86 81 h62" stroke="#a8a29e" stroke-opacity=".35" stroke-width="2.4" stroke-linecap="round"/></g>',
  // A clean bin that still sparkles.
  bin: BIRD.tail + BIRD.body + BIRD.beak + BIRD.eye + BIRD.wing + BIRD.legs +
    '<g class="prop"><path d="M108 48 h30 l-3.5 32 h-23 z" fill="#78716c"/>' +
    '<path d="M116 54 l1 21 M123 54 v21 M130 54 l-1 21" stroke="#a8a29e" stroke-width="2" stroke-linecap="round"/>' +
    '<rect x="105" y="43" width="36" height="6" rx="3" fill="#a8a29e"/>' +
    '<path d="M86 81 h62" stroke="#a8a29e" stroke-opacity=".35" stroke-width="2.4" stroke-linecap="round"/></g>' +
    '<g class="sparkle" fill="#fbbf24"><path d="M143 22 l2 6 6 2 -6 2 -2 6 -2 -6 -6 -2 6 -2z"/><path d="M106 26 l1.3 3.7 3.7 1.3 -3.7 1.3 -1.3 3.7 -1.3 -3.7 -3.7 -1.3 3.7 -1.3z"/>' +
    '<path d="M128 30 l1 2.8 2.8 1 -2.8 1 -1 2.8 -1 -2.8 -2.8 -1 2.8 -1z"/></g>',
  tag: BIRD.tail + BIRD.body + BIRD.beak + BIRD.eye + BIRD.wing + BIRD.legs +
    '<g class="prop"><path d="M102 52 h14 l8 8 -8 8 h-14 z" fill="#fbbf24"/><circle cx="106.5" cy="60" r="2" fill="#1b1816"/></g>',
};

const EMPTY = {
  inbox: ['sleep', 'All caught up.'],
  starred: ['star', 'No starred mail yet. Star a message to keep it here.'],
  newsletters: ['read', 'No newsletters. Nice and quiet.'],
  notifications: ['bell', 'No notifications. The bell has not rung in a while.'],
  sent: ['plane', 'Nothing sent yet.'],
  spam: ['shield', 'No spam. The filter ate it all.'],
  trash: ['bin', 'Trash is empty. Spotless.'],
};

function bird(kind) {
  const wrap = document.createElement('span');
  wrap.className = 'bird-art ' + kind;
  wrap.innerHTML = '<svg viewBox="-2 -12 156 100" aria-hidden="true"><defs><linearGradient id="bg" x1="0" y1="1" x2="1" y2="0">' +
    '<stop offset="0" stop-color="#ea580c"/><stop offset="1" stop-color="#fbbf24"/></linearGradient></defs>' + (BIRDS[kind] || BIRDS.sit) + '</svg>';
  return wrap;
}

const escapeHtml = (s) => String(s).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');

/// Initials at once, swapped for the picture when the server has one.
const avatarCache = new Map();
function avatarEl(address, name, size) {
  const el = h('div', { class: 'avatar', style: size ? 'width:' + size + 'px;height:' + size + 'px;font-size:' + Math.round(size / 2.6) + 'px' : null }, initials(name || address));
  if (!address) return el;
  if (!avatarCache.has(address)) {
    avatarCache.set(address, api('GET', 'avatar?address=' + encodeURIComponent(address)).then((b) => URL.createObjectURL(b)).catch(() => null));
  }
  avatarCache.get(address).then((url) => {
    if (url) put(el, h('img', { src: url, alt: '', style: 'width:100%;height:100%;border-radius:50%;object-fit:cover' }));
  });
  return el;
}

/// Center crop to a square JPEG, returned as base64.
function squareImage(file, size) {
  return new Promise((resolve, reject) => {
    const img = new Image();
    img.onload = () => {
      const side = Math.min(img.width, img.height);
      const c = document.createElement('canvas');
      c.width = c.height = size;
      c.getContext('2d').drawImage(img, (img.width - side) / 2, (img.height - side) / 2, side, side, 0, 0, size, size);
      resolve(c.toDataURL('image/jpeg', 0.88).split(',')[1]);
      URL.revokeObjectURL(img.src);
    };
    img.onerror = () => reject(new Error('That file is not an image'));
    img.src = URL.createObjectURL(file);
  });
}

/// Keeps formatting tags, links and images; drops scripts, styles and event handlers.
function cleanHtml(html) {
  const allowed = new Set(['B', 'STRONG', 'I', 'EM', 'U', 'A', 'BR', 'P', 'DIV', 'SPAN', 'FONT', 'IMG', 'UL', 'OL', 'LI', 'SMALL', 'HR']);
  const doc = new DOMParser().parseFromString('<div>' + html + '</div>', 'text/html');
  const walk = (node) => {
    for (const child of [...node.children]) {
      if (!allowed.has(child.tagName)) { child.replaceWith(...(['SCRIPT', 'STYLE', 'IFRAME', 'OBJECT'].includes(child.tagName) ? [] : child.childNodes)); continue; }
      for (const a of [...child.attributes]) {
        const ok = ['href', 'src', 'alt', 'style', 'color', 'width', 'height', 'target'].includes(a.name) && !/^\s*javascript:/i.test(a.value);
        if (!ok) child.removeAttribute(a.name);
      }
      if (child.tagName === 'A') child.setAttribute('target', '_blank');
      walk(child);
    }
  };
  const root = doc.body.firstChild;
  walk(root);
  return root.innerHTML;
}

function signatureEditor(initial) {
  const area = h('div', { class: 'sig-edit', contenteditable: 'true', role: 'textbox', 'aria-multiline': 'true', 'aria-label': 'Signature' });
  area.innerHTML = cleanHtml(initial || '');
  const cmd = (name, value) => { area.focus(); document.execCommand(name, false, value); };
  const color = h('input', { type: 'color', value: '#ea580c', title: 'Text color', class: 'sig-color', oninput: (e) => cmd('foreColor', e.target.value) });
  const tool = (label, title, fn) => h('button', { type: 'button', class: 'btn small', title, onclick: fn }, label);
  const bar = h('div', { class: 'sig-bar' },
    tool(h('b', {}, 'B'), 'Bold', () => cmd('bold')),
    tool(h('i', {}, 'I'), 'Italic', () => cmd('italic')),
    tool(h('u', {}, 'U'), 'Underline', () => cmd('underline')),
    tool('Small', 'Smaller text', () => cmd('fontSize', '2')),
    tool('Link', 'Add a link', () => { const u = prompt('Link address (https://…)'); if (u && /^https?:\/\//.test(u)) cmd('createLink', u); }),
    tool(icon('image'), 'Image from a web address, e.g. your logo', () => { const u = prompt('Image address (https://…)'); if (u && /^https:\/\//.test(u)) cmd('insertImage', u); }),
    color,
    tool('Clear', 'Remove formatting', () => cmd('removeFormat')));
  area.addEventListener('paste', (e) => {
    e.preventDefault();
    const html = e.clipboardData.getData('text/html');
    if (html) cmd('insertHTML', cleanHtml(html)); else cmd('insertText', e.clipboardData.getData('text/plain'));
  });
  return {
    el: h('div', { class: 'sig-wrap' }, bar, area),
    html: () => cleanHtml(area.innerHTML).replace(/^(<br>)+|(<br>)+$/g, ''),
    text: () => area.innerText.trim(),
  };
}

/// `action` = { label, run, ms } adds a button, e.g. Undo.
function toast(msg, bad, action) {
  const t = h('div', { class: 'toast' + (bad ? ' bad' : '') }, h('span', {}, msg),
    action ? h('button', { class: 'toast-action', onclick: () => { t.remove(); action.run(); } }, action.label) : null);
  document.getElementById('toasts').append(t);
  setTimeout(() => t.remove(), action ? action.ms || 7000 : bad ? 6000 : 3200);
  return t;
}

function undoable(msg, undo) {
  toast(msg, false, { label: 'Undo', run: async () => {
    try { await undo(); toast('Undone'); } catch (e) { toast(e.message, true); }
    loadList(true);
    refreshCounts();
  } });
}

async function api(method, path, body) {
  const headers = {};
  if (token) headers.Authorization = 'Bearer ' + token;
  if (body !== undefined) headers['Content-Type'] = 'application/json';
  const r = await fetch('/api/' + path, { method, headers, body: body === undefined ? undefined : JSON.stringify(body) });
  if (r.status === 401 && token && path !== 'login') {
    signOut();
    throw new Error('Your session ended, please log in again');
  }
  const json = (r.headers.get('content-type') || '').includes('json');
  const data = json ? await r.json() : await r.blob();
  if (!r.ok) throw new Error((json && data.error) || r.statusText);
  return data;
}

async function download(path, name) {
  try {
    const blob = await api('GET', path);
    const url = URL.createObjectURL(blob);
    const a = h('a', { href: url, download: name });
    document.body.append(a);
    a.click();
    a.remove();
    setTimeout(() => URL.revokeObjectURL(url), 5000);
  } catch (e) { toast(e.message, true); }
}

// ---------- attachments ----------

function previewKind(a) {
  const t = (a.content_type || '').toLowerCase(), n = (a.filename || '').toLowerCase();
  if (/^image\/(png|jpe?g|gif|webp|avif|bmp)$/.test(t) || /\.(png|jpe?g|gif|webp|avif|bmp)$/.test(n)) return 'image';
  if (t === 'application/pdf' || n.endsWith('.pdf')) return 'pdf';
  if (/^text\/(plain|csv)$/.test(t) || /\.(txt|csv|log|md)$/.test(n)) return 'text';
  return null;
}

const previewCache = new Map();
async function previewUrl(id, a, kind) {
  const key = id + '/' + a.index;
  if (!previewCache.has(key)) {
    previewCache.set(key, api('GET', 'messages/' + id + '/attachments/' + a.index).then(async (blob) => {
      if (kind === 'text') return (await blob.slice(0, 64 << 10).text());
      const type = kind === 'pdf' ? 'application/pdf' : (a.content_type || 'image/png');
      return URL.createObjectURL(new Blob([blob], { type }));
    }));
  }
  try { return await previewCache.get(key); } catch (e) { previewCache.delete(key); throw e; }
}

function previewBody(kind, src, name) {
  if (kind === 'image') return h('img', { src, alt: name });
  if (kind === 'pdf') return h('iframe', { src: src + '#toolbar=0&navpanes=0', title: name });
  return h('pre', {}, src);
}

function saveAttachment(id, a) {
  if (a.danger && !confirm(a.filename + '\n\n' + a.warning + '\n\nDownload it anyway?')) return;
  download('messages/' + id + '/attachments/' + a.index, a.filename);
}

let hoverEl = null, hoverTimer = null;
function hideHover() { clearTimeout(hoverTimer); if (hoverEl) { hoverEl.remove(); hoverEl = null; } }

function fileChip(id, a) {
  const kind = a.danger ? null : previewKind(a);
  const chip = h('span', { class: 'file' + (a.danger ? ' danger' : a.warning ? ' warn' : ''), title: a.warning || (kind ? 'Click to preview' : 'Download'),
    onclick: () => { hideHover(); if (kind) openPreview(id, a, kind); else saveAttachment(id, a); } },
  icon(a.warning ? 'alert' : 'clip'), a.filename, h('span', { class: 'muted' }, fmtSize(a.size)));
  if (kind && matchMedia('(hover: hover)').matches) {
    chip.addEventListener('mouseenter', () => {
      hoverTimer = setTimeout(async () => {
        hideHover();
        const box = h('div', { class: 'hover-preview' }, h('div', { class: 'empty' }, 'Loading…'));
        hoverEl = box;
        document.body.append(box);
        const r = chip.getBoundingClientRect();
        const w = kind === 'pdf' ? 420 : 320, hgt = kind === 'pdf' ? 540 : 260;
        box.style.width = w + 'px';
        box.style.height = hgt + 'px';
        box.style.left = Math.max(8, Math.min(r.left, innerWidth - w - 8)) + 'px';
        box.style.top = (r.bottom + hgt + 8 < innerHeight ? r.bottom + 6 : Math.max(8, r.top - hgt - 6)) + 'px';
        try {
          const src = await previewUrl(id, a, kind);
          if (hoverEl === box) put(box, previewBody(kind, src, a.filename));
        } catch { hideHover(); }
      }, 350);
    });
    chip.addEventListener('mouseleave', hideHover);
  }
  return chip;
}

async function openPreview(id, a, kind) {
  const body = h('div', { class: 'preview-body' }, h('div', { class: 'empty' }, 'Loading…'));
  const close = () => overlay.remove();
  const overlay = h('div', { class: 'overlay preview', onclick: (e) => { if (e.target === overlay) close(); } },
    h('div', { class: 'preview-card' },
      h('div', { class: 'preview-head' }, icon('clip'), h('b', { class: 'grow' }, a.filename), h('span', { class: 'muted' }, fmtSize(a.size)),
        h('button', { class: 'btn small', onclick: () => saveAttachment(id, a) }, icon('download'), 'Download'),
        h('button', { class: 'btn small icon ghost', title: 'Close', onclick: close }, icon('x'))),
      body));
  overlay.tabIndex = -1;
  overlay.addEventListener('keydown', (e) => { if (e.key === 'Escape') close(); });
  document.body.append(overlay);
  overlay.focus();
  try { put(body, previewBody(kind, await previewUrl(id, a, kind), a.filename)); } catch (e) { put(body, h('div', { class: 'empty' }, e.message)); }
}

// ---------- links in spam ----------

// Spam may link to phishing pages; send clicks through a page that asks first.
function guardLinks(html) {
  const doc = new DOMParser().parseFromString(html, 'text/html');
  for (const el of doc.querySelectorAll('a[href], area[href]')) {
    const href = el.getAttribute('href').trim();
    if (/^(https?:|mailto:)/i.test(href)) el.setAttribute('href', location.origin + '/#/go?u=' + encodeURIComponent(href));
    else if (!href.startsWith('#')) el.removeAttribute('href');
  }
  return doc.documentElement.outerHTML;
}

function renderGo() {
  const raw = new URLSearchParams(location.hash.slice(location.hash.indexOf('?') + 1)).get('u') || '';
  let url = null;
  try { url = new URL(raw); } catch { /* shown as invalid */ }
  const ok = url && /^(https?|mailto):$/.test(url.protocol);
  document.title = 'Open this link? · wren';
  const copy = h('button', { class: 'btn' }, icon('copy'), 'Copy link');
  copy.addEventListener('click', async () => { try { await navigator.clipboard.writeText(raw); toast('Link copied'); } catch { toast('Copying is blocked here, select the address instead', true); } });
  put(root, h('div', { class: 'auth' }, h('div', { class: 'card go' },
    h('div', { class: 'go-icon' }, icon('alert')),
    h('h1', {}, 'Open this link?'),
    h('p', { class: 'muted' }, 'It comes from a message in Spam. Links like this often lead to fake login pages or downloads that harm your computer.'),
    ok ? h('div', { class: 'go-host' }, h('span', { class: 'muted' }, url.protocol === 'mailto:' ? 'Mail to' : 'Goes to'), h('b', {}, url.protocol === 'mailto:' ? url.pathname : url.hostname)) : h('div', { class: 'error' }, 'This is not a web address.'),
    ok ? h('div', { class: 'go-url mono' }, raw) : null,
    h('div', { class: 'row' },
      h('button', { class: 'btn primary', onclick: () => { window.close(); setTimeout(() => { location.href = '/'; }, 300); } }, 'Close'),
      ok ? h('a', { class: 'btn', href: raw, rel: 'noopener noreferrer' }, 'Open anyway') : null,
      ok ? copy : null))));
}

function busy(btn, fn) {
  return async (ev) => {
    ev && ev.preventDefault && ev.preventDefault();
    if (btn.disabled) return;
    btn.disabled = true;
    try { await fn(); } catch (e) { toast(e.message, true); } finally { btn.disabled = false; }
  };
}

const fmtSize = (n) => n < 1024 ? n + ' B' : n < 1048576 ? (n / 1024).toFixed(0) + ' KB' : (n / 1048576).toFixed(1) + ' MB';
function fmtTime(ts) {
  const d = new Date(ts * 1000), now = new Date();
  if (d.toDateString() === now.toDateString()) return d.toLocaleTimeString(undefined, { hour: '2-digit', minute: '2-digit' });
  if (d.getFullYear() === now.getFullYear()) return d.toLocaleDateString(undefined, { day: 'numeric', month: 'short' });
  return d.toLocaleDateString(undefined, { day: 'numeric', month: 'short', year: 'numeric' });
}
const fmtFull = (ts) => new Date(ts * 1000).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' });
const initials = (s) => (s || '?').replace(/@.*/, '').split(/[\s._-]+/).filter(Boolean).slice(0, 2).map((w) => w[0].toUpperCase()).join('') || '?';
const label = (c) => ({ inbox: 'Inbox', newsletters: 'Newsletters', notifications: 'Notifications', starred: 'Starred', sent: 'Sent', spam: 'Spam', trash: 'Trash' })[c] || c;
const iconFor = (c) => ICONS[c] ? c : 'tag';
function debounce(fn, ms) { let t; return (...a) => { clearTimeout(t); t = setTimeout(() => fn(...a), ms); }; }
function copyBox(text) {
  return h('div', { class: 'copybox' }, h('code', { class: 'mono' }, text),
    h('button', { class: 'btn small icon ghost', title: 'Copy', onclick: () => navigator.clipboard.writeText(text).then(() => toast('Copied')) }, icon('copy')));
}

function applyTheme() {
  const t = local.get('wren.theme');
  if (t === 'light' || t === 'dark') document.documentElement.dataset.theme = t;
  else delete document.documentElement.dataset.theme;
}

function signOut() {
  if (token) fetch('/api/logout', { method: 'POST', headers: { Authorization: 'Bearer ' + token } }).catch(() => {});
  token = null;
  me = null;
  local.set('wren.token', null);
  location.hash = '';
  boot();
}

// ---------- auth screens ----------

function authFrame(...content) {
  root.className = '';
  put(root, h('div', { class: 'auth' }, h('div', { class: 'card' },
    h('div', { class: 'brand' }, h('img', { src: '/wordmark.svg', alt: 'wren', width: 220 })), ...content)));
}

function renderLogin() {
  const err = h('div', { class: 'error hide' });
  const address = h('input', { type: 'email', autocomplete: 'username', required: true, placeholder: 'you@example.com' });
  const password = h('input', { type: 'password', autocomplete: 'current-password', required: true });
  const btn = h('button', { class: 'btn primary', type: 'submit', style: 'width:100%;height:42px' }, 'Log in');
  const form = h('form', {},
    h('h1', {}, 'Welcome back'), h('p', { class: 'lead' }, 'Log in with your mail address.'), err,
    h('label', { class: 'field' }, h('span', {}, 'Address'), address),
    h('label', { class: 'field' }, h('span', {}, 'Password'), password), btn);
  form.addEventListener('submit', busy(btn, async () => {
    err.classList.add('hide');
    try {
      const r = await api('POST', 'login', { address: address.value, password: password.value });
      token = r.token;
      local.set('wren.token', token);
      boot();
    } catch (e) { err.textContent = e.message; err.classList.remove('hide'); }
  }));
  authFrame(form);
  address.focus();
}

function renderSetup(info) {
  const data = { code: '', address: '', name: '', password: '', hostname: info.hostname && info.hostname !== 'localhost' ? info.hostname : '', domains: (info.domains || []).join(', ') };
  let step = 0;
  const draw = () => {
    const err = h('div', { class: 'error hide' });
    const fail = (m) => { err.textContent = m; err.classList.remove('hide'); };
    const steps = h('div', { class: 'steps' }, [0, 1, 2, 3].map((i) => h('i', { class: i <= step ? 'on' : '' })));
    let body;
    if (step === 0) {
      const code = h('input', { class: 'code-input', maxlength: 6, value: data.code, autocomplete: 'off', spellcheck: 'false' });
      const next = h('button', { class: 'btn primary', type: 'submit', style: 'width:100%' }, 'Continue');
      body = h('form', { onsubmit: (e) => { e.preventDefault(); if (code.value.trim().length < 6) return fail('The code has six characters.'); data.code = code.value.trim(); step = 1; draw(); } },
        h('h1', {}, 'Set up wren'), h('p', { class: 'lead' }, 'wren printed a setup code when it started. Find it in the server log, for example with ', h('code', { class: 'mono' }, 'docker logs wren'), '.'),
        err, h('label', { class: 'field' }, h('span', {}, 'Setup code'), code), next);
      setTimeout(() => code.focus());
    } else if (step === 1) {
      const address = h('input', { type: 'email', value: data.address, placeholder: 'you@example.com', required: true, autocomplete: 'username' });
      const name = h('input', { value: data.name, placeholder: 'Your name', autocomplete: 'name' });
      const pw = h('input', { type: 'password', value: data.password, required: true, autocomplete: 'new-password', minlength: 8 });
      const pw2 = h('input', { type: 'password', value: data.password, required: true, autocomplete: 'new-password' });
      body = h('form', { onsubmit: (e) => {
        e.preventDefault();
        if (pw.value.length < 8) return fail('Use at least 8 characters for the password.');
        if (pw.value !== pw2.value) return fail('The passwords differ.');
        Object.assign(data, { address: address.value.trim().toLowerCase(), name: name.value.trim(), password: pw.value });
        const domain = data.address.split('@')[1] || '';
        if (!data.hostname) data.hostname = 'mail.' + domain;
        step = 2; draw();
      } },
        h('h1', {}, 'Your account'), h('p', { class: 'lead' }, 'This becomes the admin account and your first mailbox. The domain of this address is added to wren.'),
        err, h('label', { class: 'field' }, h('span', {}, 'Mail address'), address), h('label', { class: 'field' }, h('span', {}, 'Name'), name),
        h('div', { class: 'grid2' }, h('label', { class: 'field' }, h('span', {}, 'Password'), pw), h('label', { class: 'field' }, h('span', {}, 'Repeat'), pw2)),
        h('div', { class: 'row' }, h('button', { class: 'btn', type: 'button', onclick: () => { step = 0; draw(); } }, 'Back'), h('span', { class: 'grow' }), h('button', { class: 'btn primary', type: 'submit' }, 'Continue')));
      setTimeout(() => address.focus());
    } else if (step === 2) {
      const hostname = h('input', { value: data.hostname, required: true, placeholder: 'mail.example.com' });
      const domains = h('input', { value: data.domains, placeholder: 'example.org, example.net' });
      const finish = h('button', { class: 'btn primary', type: 'submit' }, 'Finish setup');
      const form = h('form', {},
        h('h1', {}, 'Your server'), h('p', { class: 'lead' }, 'The host name other servers use to reach wren, and any further domains it should receive mail for.'),
        err, h('label', { class: 'field' }, h('span', {}, 'Host name'), hostname, h('small', {}, 'Point an A record of this name to the server. The next step shows how.')),
        h('label', { class: 'field' }, h('span', {}, 'More domains (optional)'), domains, h('small', {}, (data.address.split('@')[1] || 'Your domain') + ' is added for you.')),
        h('div', { class: 'row' }, h('button', { class: 'btn', type: 'button', onclick: () => { step = 1; draw(); } }, 'Back'), h('span', { class: 'grow' }), finish));
      form.addEventListener('submit', busy(finish, async () => {
        data.hostname = hostname.value.trim();
        data.domains = domains.value;
        try {
          const r = await api('POST', 'setup', { code: data.code, address: data.address, name: data.name, password: data.password, hostname: data.hostname,
            domains: data.domains.split(/[,\s]+/).filter(Boolean) });
          token = r.token;
          local.set('wren.token', token);
          step = 3; draw();
        } catch (e) { fail(e.message); if (/code/i.test(e.message)) { step = 0; setTimeout(() => fail(e.message)); } }
      }));
      body = form;
    } else {
      const box = h('div', {}, h('p', { class: 'muted' }, 'Checking DNS…'));
      body = h('div', {}, h('h1', {}, 'Connect your domain'),
        h('p', { class: 'lead' }, 'Set these records at your DNS provider. They can take a while to show up; this page checks them live.'),
        box, h('div', { class: 'row', style: 'margin-top:16px' },
          h('button', { class: 'btn', onclick: () => dnsInto(box) }, icon('refresh'), 'Check again'), h('span', { class: 'grow' }),
          h('button', { class: 'btn primary', onclick: () => { location.hash = '#/mail/inbox'; boot(); } }, 'Open wren')));
      dnsInto(box, true);
    }
    root.className = '';
    put(root, h('div', { class: 'auth' }, h('div', { class: 'card', style: step === 3 ? 'width:min(720px,100%)' : '' },
      h('div', { class: 'brand' }, h('img', { src: step === 0 ? '/wordmark.svg' : '/logo.svg', alt: 'wren', width: 200 })), steps, body)));
  };
  draw();
}

// ---------- DNS records ----------

async function dnsInto(box, compact) {
  put(box, h('p', { class: 'muted' }, 'Checking DNS…'));
  try {
    const r = await api('GET', 'admin/dns');
    if (!r.domains.length) { put(box, h('p', { class: 'muted' }, 'Add a domain first.')); return; }
    put(box, ...r.domains.map((d) => h('div', { class: compact ? '' : 'section' },
      h('h3', {}, d.domain, ' ', h('span', { class: 'badge ' + (d.records.every((x) => x.ok) ? 'good' : 'warn') }, d.records.filter((x) => x.ok).length + ' of ' + d.records.length + ' set')),
      d.records.map((rec) => h('div', { class: 'rec' },
        h('span', { class: 'st ' + (rec.ok ? 'ok' : 'no'), title: rec.ok ? 'found' : 'missing' }, icon(rec.ok ? 'check' : 'x')),
        h('b', { class: 'mono' }, rec.type),
        h('div', { style: 'min-width:0;display:grid;gap:6px' },
          h('div', { class: 'row' }, h('span', { class: 'mono' }, rec.name), h('span', { class: 'muted', style: 'font-size:12.5px' }, rec.why)),
          copyBox(rec.value),
          rec.found && (Array.isArray(rec.found) ? rec.found.length : true) ? h('small', { class: 'muted' }, 'Found: ', Array.isArray(rec.found) ? rec.found.join(', ') : rec.found) : null))))));
  } catch (e) { put(box, h('div', { class: 'error' }, e.message)); }
}

// ---------- shell ----------

let shell, nav, main, searchInput;

function navLink(href, ic, text, count, key) {
  const n = count && count.unread ? h('span', { class: 'n unread' }, count.unread) : count && count.total ? h('span', { class: 'n' }, count.total) : null;
  return h('a', { href, 'data-href': key || href }, icon(ic), h('span', { style: 'overflow:hidden;text-overflow:ellipsis;white-space:nowrap' }, text), n);
}

/// Mail links point into a shared mailbox while one is open.
function mailHref(cat, id) {
  const base = view.mailbox ? '#/box/' + encodeURIComponent(view.mailbox) + '/' : '#/mail/';
  return base + encodeURIComponent(cat) + (id ? '/' + id : '');
}

function drawNav() {
  const cats = (me.categories || []).slice();
  const order = ['inbox', 'starred', 'newsletters', 'notifications', 'sent', 'spam', 'trash'];
  const builtin = order.filter((c) => c === 'starred' || cats.includes(c));
  const custom = cats.filter((c) => !order.includes(c));
  const countFor = (c) => ['spam', 'trash', 'sent', 'starred'].includes(c) ? { total: counts[c] && counts[c].total } : { unread: counts[c] && counts[c].unread };
  const links = [
    h('h6', {}, 'Mail'),
    builtin.map((c) => navLink('#/mail/' + c, iconFor(c), label(c), countFor(c))),
    custom.length ? h('h6', {}, 'Categories') : null,
    custom.map((c) => navLink('#/mail/' + encodeURIComponent(c), 'tag', c, counts[c])),
    (me.shared || []).length ? h('h6', {}, 'Shared') : null,
    (me.shared || []).map((s) => navLink('#/box/' + encodeURIComponent(s.email) + '/inbox', 'users', s.email, null, '#/box/' + encodeURIComponent(s.email))),
    h('h6', {}, 'Tools'),
    navLink('#/newsletters', 'unsub', 'Unsubscribe'),
    navLink('#/settings', 'settings', 'Settings'),
  ];
  if (me.user.admin) {
    links.push(h('h6', {}, 'Server'),
      navLink('#/admin/overview', 'overview', 'Overview'), navLink('#/admin/users', 'users', 'Accounts'),
      navLink('#/admin/domains', 'globe', 'Domains & DNS'), navLink('#/admin/signature', 'compose', 'Signature'),
      navLink('#/admin/delivery', 'relay', 'Delivery'),
      navLink('#/admin/spam', 'spam', 'Spam filter'), navLink('#/admin/webhooks', 'webhook', 'Webhooks'),
      navLink('#/admin/shared', 'users', 'Shared accounts'), navLink('#/admin/queue', 'queue', 'Queue'));
  }
  put(nav, ...links.flat().filter(Boolean));
  markNav();
}

function markNav() {
  const cur = location.hash.split('/').slice(0, 3).join('/');
  for (const a of nav.querySelectorAll('a')) a.classList.toggle('on', a.dataset.href === cur || (cur.startsWith('#/admin') && a.dataset.href === cur));
}

async function refreshCounts() {
  if (!me || !me.user.address) return;
  try { counts = await api('GET', 'mailbox/counts'); drawNav(); } catch { /* keep old counts */ }
  const unread = counts.inbox ? counts.inbox.unread : 0;
  document.title = unread ? '(' + unread + ') wren' : 'wren';
}

function renderShell() {
  root.className = '';
  nav = h('nav', { class: 'nav' });
  main = h('div', { class: 'content' });
  searchInput = h('input', { type: 'search', placeholder: 'Search mail', 'aria-label': 'Search mail' });
  searchInput.addEventListener('input', debounce(() => { view.q = searchInput.value.trim(); if (!location.hash.startsWith('#/mail')) location.hash = '#/mail/' + view.category; else loadList(true); }, 250));
  const u = me.user;
  shell = h('div', { class: 'shell' },
    h('aside', { class: 'side' },
      h('div', { class: 'logo' }, h('a', { href: '#/mail/inbox' }, h('img', { src: '/logo.svg', alt: 'wren' })),
        h('button', { class: 'btn small icon ghost', title: 'Toggle theme', onclick: () => {
          const cur = document.documentElement.dataset.theme || (matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light');
          local.set('wren.theme', cur === 'dark' ? 'light' : 'dark'); applyTheme();
        } }, icon('moon'))),
      u.address ? h('button', { class: 'btn primary compose', onclick: () => compose() }, icon('compose'), 'New message') : null,
      nav,
      h('div', { class: 'me' }, avatarEl(u.address, u.name || u.address),
        h('div', { class: 'who' }, h('b', {}, u.name || (u.address || 'API').split('@')[0]), h('span', {}, u.address || 'token')),
        h('button', { class: 'btn small icon ghost', title: 'Log out', onclick: signOut }, icon('logout')))),
    h('div', { class: 'main' },
      h('div', { class: 'top' },
        h('button', { class: 'btn icon ghost menu', onclick: () => shell.classList.toggle('drawer') }, icon('menu')),
        h('div', { class: 'search' }, icon('search'), searchInput, h('kbd', { title: 'Press / to search' }, '/')),
        u.admin && me.update ? h('a', { class: 'update-pill', href: '#/admin/overview', title: 'See what is new and update' }, icon('download'), 'wren ' + me.update) : null),
      main));
  shell.addEventListener('click', (e) => {
    if (e.target.closest('.nav a') || (!e.target.closest('.side') && !e.target.closest('.menu'))) shell.classList.remove('drawer');
  });
  put(root, shell);
  drawNav();
  refreshCounts();
}

function route() {
  if (location.hash.startsWith('#/go?')) { renderGo(); return; }
  if (!me) return;
  const parts = (location.hash.slice(1) || '/mail/inbox').split('/').filter(Boolean).map(decodeURIComponent);
  markNav();
  if (parts[0] === 'mail') return showMail(parts[1] || 'inbox', parts[2], null);
  if (parts[0] === 'box' && parts[1]) return showMail(parts[2] || 'inbox', parts[3], parts[1].toLowerCase());
  if (parts[0] === 'newsletters') return pageNewsletters();
  if (parts[0] === 'settings') return pageSettings();
  if (parts[0] === 'admin' && me.user.admin) return pageAdmin(parts[1] || 'overview');
  location.hash = '#/mail/inbox';
}

// ---------- mail ----------

let listEl, readerEl, mailEl;

function showMail(category, id, mailbox) {
  if (!me.user.address) { location.hash = '#/admin/overview'; return; }
  const boxChanged = (view.mailbox || null) !== (mailbox || null);
  const fresh = !mailEl || !main.contains(mailEl) || view.category !== category || boxChanged;
  if (fresh) {
    view.category = category;
    view.mailbox = mailbox || null;
    view.sel.clear();
    view.selecting = false;
    closeMenu();
    if (boxChanged) live();
    listEl = h('section', { class: 'list' });
    readerEl = h('section', { class: 'reader' });
    mailEl = h('div', { class: 'mail' }, listEl, readerEl);
    put(main, mailEl);
    loadList(true);
  }
  if (id) openMessage(id); else { view.open = null; mailEl.classList.remove('reading'); readerEmpty(); highlight(); }
}

function readerEmpty() {
  put(readerEl, h('div', { class: 'empty', style: 'height:100%' }, bird('letter'), h('div', {}, 'Pick a message to read it.')));
}

async function loadList(reset) {
  if (view.loading && !reset) return;
  if (reset) { view.offset = 0; view.done = false; view.messages = []; }
  view.loading = true;
  const params = new URLSearchParams({ category: view.category, limit: 50, offset: view.offset });
  if (view.q) params.set('q', view.q);
  if (view.mailbox) params.set('mailbox', view.mailbox);
  try {
    const r = await api('GET', 'mailbox?' + params);
    view.messages = reset ? r.messages : view.messages.concat(r.messages);
    view.offset += r.messages.length;
    view.done = r.messages.length < 50;
    drawList();
  } catch (e) { toast(e.message, true); } finally { view.loading = false; }
}

function drawList() {
  const c = view.category;
  const boxPicker = view.mailbox ? h('select', { class: 'btn small', style: 'width:auto', onchange: (e) => { location.hash = mailHref(e.target.value); } },
    ['inbox', 'newsletters', 'notifications', 'spam', 'sent', 'trash'].map((x) => h('option', { value: x, selected: x === c }, label(x)))) : null;
  const title = view.q ? 'Search' : view.mailbox ? h('span', { title: view.mailbox }, view.mailbox) : label(c);
  const head = h('div', { class: 'head' }, h('h2', { style: 'overflow:hidden;text-overflow:ellipsis;white-space:nowrap;text-transform:none' }, title), boxPicker, h('span', { class: 'grow' }),
    (c === 'trash' || c === 'spam') && view.messages.length ? h('button', { class: 'btn small danger', onclick: emptyFolder }, 'Empty') : null,
    view.messages.length ? h('button', { class: 'btn small icon ghost', title: 'Select messages', onclick: () => { view.selecting = true; drawList(); highlight(); } }, icon('select')) : null,
    h('button', { class: 'btn small icon ghost', title: 'Refresh', onclick: () => { loadList(true); refreshCounts(); } }, icon('refresh')));
  const items = view.messages.map((m) => {
    const star = h('span', { class: 'star' + (m.starred ? ' on' : '') }, m.starred ? icon('starred') : null);
    const el = h('div', { class: 'item' + (m.seen ? '' : ' unread') + (view.open === m.id ? ' on' : '') + (view.sel.has(m.id) ? ' sel' : ''), 'data-id': m.id,
      onclick: (e) => itemClick(e, m), oncontextmenu: (e) => { e.preventDefault(); mailMenu(m, e.clientX, e.clientY); } },
      h('span', { class: 'dot' }, view.sel.has(m.id) ? icon('check') : null),
      h('span', { class: 'from' }, c === 'sent' ? 'To: ' + (m.to || '') : (m.from_name || m.from || '(unknown sender)')),
      h('span', { class: 'time' }, h('span', { class: 'flags' }, star, m.attachments ? icon('clip') : null), ' ', fmtTime(m.received)),
      h('span', { class: 'subj' }, m.subject || '(no subject)', c === 'spam' && m.spam_score > 0 ? h('span', { class: 'badge warn', style: 'margin-left:6px', title: 'Spam score' }, 'score ' + m.spam_score.toFixed(1)) : null),
      h('span', { class: 'prev' }, m.account ? h('span', { class: 'badge', style: 'margin-right:6px' }, 'via ' + viaName(m.account)) : null, m.preview));
    longPress(el, (x, y) => mailMenu(m, x, y));
    return el;
  });
  const [art, note] = view.q ? ['search', 'Nothing matches your search.'] : EMPTY[c] || ['tag', 'Nothing in this category yet.'];
  const empty = !items.length ? h('div', { class: 'empty' }, bird(art), h('div', {}, note)) : null;
  const more = !view.done ? h('button', { class: 'btn small more', onclick: () => loadList(false) }, 'Load more') : null;
  const selecting = view.selecting || view.sel.size > 0;
  listEl.classList.toggle('selecting', selecting);
  put(listEl, selecting ? selectionBar() : head, ...items, empty, more);
}

function highlight() {
  for (const el of listEl.querySelectorAll('.item')) el.classList.toggle('on', el.dataset.id === view.open);
}

// ---------- context menu and multi-select ----------

function itemClick(e, m) {
  if (Date.now() - longPressAt < 600) return;
  const ids = view.messages.map((x) => x.id);
  if (e.shiftKey && view.anchor && ids.includes(view.anchor)) {
    const [a, b] = [ids.indexOf(view.anchor), ids.indexOf(m.id)].sort((x, y) => x - y);
    for (const id of ids.slice(a, b + 1)) view.sel.add(id);
    drawList(); highlight();
    return;
  }
  if (e.ctrlKey || e.metaKey || view.sel.size || view.selecting) {
    toggleSel(m.id);
    return;
  }
  location.hash = mailHref(view.category, m.id);
}

function toggleSel(id) {
  if (view.sel.has(id)) view.sel.delete(id); else view.sel.add(id);
  view.anchor = id;
  drawList(); highlight();
}

function clearSel() {
  if (!view.sel.size && !view.selecting) return;
  view.selecting = false;
  view.sel.clear();
  view.anchor = null;
  drawList(); highlight();
}

let longPressAt = 0;
function longPress(el, fn) {
  let timer = null, sx = 0, sy = 0;
  const stop = () => { clearTimeout(timer); timer = null; };
  el.addEventListener('pointerdown', (e) => {
    if (e.pointerType !== 'touch') return;
    sx = e.clientX; sy = e.clientY;
    timer = setTimeout(() => { timer = null; longPressAt = Date.now(); if (navigator.vibrate) navigator.vibrate(15); fn(sx, sy); }, 480);
  });
  el.addEventListener('pointermove', (e) => { if (timer && Math.hypot(e.clientX - sx, e.clientY - sy) > 10) stop(); });
  el.addEventListener('pointerup', stop);
  el.addEventListener('pointercancel', stop);
  // Touch browsers fire their own context menu on long press; ours already opened.
  el.addEventListener('contextmenu', (e) => { if (Date.now() - longPressAt < 800) e.preventDefault(); }, true);
}

function selected() {
  return view.messages.filter((m) => view.sel.has(m.id));
}

// Applies one change to several messages and offers a single undo.
async function bulk(msgs, change, text) {
  if (!msgs.length) return;
  const before = msgs.map((m) => ({ id: m.id, seen: m.seen, starred: m.starred, category: m.category }));
  try {
    await Promise.all(msgs.map((m) => api('PATCH', 'messages/' + m.id, change)));
  } catch (e) { toast(e.message, true); }
  view.sel.clear();
  view.selecting = false;
  if (change.category && msgs.some((m) => m.id === view.open)) location.hash = mailHref(view.category);
  loadList(true); refreshCounts();
  if (view.open && change.starred !== undefined && msgs.some((m) => m.id === view.open)) openMessage(view.open);
  undoable(text, () => Promise.all(before.map((b) => api('PATCH', 'messages/' + b.id, { seen: b.seen, starred: b.starred, category: b.category }))));
}

async function bulkDelete(msgs) {
  if (!msgs.length) return;
  const forGood = msgs.every((m) => m.category === 'trash');
  if (forGood && !confirm(msgs.length === 1 ? 'Delete this message for good?' : 'Delete ' + msgs.length + ' messages for good?')) return;
  const before = msgs.map((m) => ({ id: m.id, category: m.category }));
  try {
    await Promise.all(msgs.map((m) => api('DELETE', 'messages/' + m.id)));
  } catch (e) { toast(e.message, true); }
  view.sel.clear();
  view.selecting = false;
  if (msgs.some((m) => m.id === view.open)) location.hash = mailHref(view.category);
  loadList(true); refreshCounts();
  const n = msgs.length === 1 ? 'Message' : msgs.length + ' messages';
  if (forGood) toast(n + ' deleted');
  else undoable(n + ' moved to trash', () => Promise.all(before.filter((b) => b.category !== 'trash').map((b) => api('PATCH', 'messages/' + b.id, { category: b.category }))));
}

async function blockSenders(msgs) {
  const senders = [...new Set(msgs.map((m) => (m.from || '').toLowerCase()).filter(Boolean))];
  if (!senders.length) return;
  const p = Object.assign({}, me.prefs);
  const had = p.blocked || [];
  p.blocked = [...had, ...senders.filter((s) => !had.map((x) => x.toLowerCase()).includes(s))];
  try {
    me.prefs = (await api('PUT', 'me/prefs', p)).prefs;
  } catch (e) { toast(e.message, true); return; }
  clearSel();
  toast(senders.length === 1 ? 'Blocked ' + senders[0] + ', their mail goes to Trash' : senders.length + ' senders blocked', false, { label: 'Undo', run: async () => {
    me.prefs = (await api('PUT', 'me/prefs', Object.assign({}, me.prefs, { blocked: had }))).prefs;
    toast('Unblocked');
  } });
}

async function replyTo(m, forward) {
  try { reply(await api('GET', 'messages/' + m.id), forward); } catch (e) { toast(e.message, true); }
}

// Actions for one message, or for the whole selection when the message is part of it.
function mailActions(m) {
  const many = view.sel.size > 1 && view.sel.has(m.id);
  const msgs = many ? selected() : [m];
  const n = msgs.length;
  const allSeen = msgs.every((x) => x.seen), allStarred = msgs.every((x) => x.starred), allSpam = msgs.every((x) => x.category === 'spam');
  const cats = (me.categories || []).filter((c) => c !== 'sent' && c !== 'starred');
  const items = [];
  if (!many) {
    items.push({ icon: 'mail', label: 'Open', run: () => { location.hash = mailHref(view.category, m.id); } });
    if (view.category !== 'sent') items.push({ icon: 'reply', label: 'Reply', run: () => replyTo(m, false) });
    items.push({ icon: 'forward', label: 'Forward', run: () => replyTo(m, true) }, { sep: true });
  }
  items.push(
    { icon: 'unread', label: allSeen ? 'Mark as unread' : 'Mark as read', run: () => bulk(msgs, { seen: !allSeen }, allSeen ? 'Marked as unread' : 'Marked as read') },
    { icon: 'starred', label: allStarred ? 'Remove star' : 'Star', run: () => bulk(msgs, { starred: !allStarred }, allStarred ? 'Star removed' : 'Starred') },
    { icon: 'tag', label: 'Move to', sub: cats.filter((c) => !msgs.every((x) => x.category === c)).map((c) => ({ icon: iconFor(c), label: label(c), run: () => bulk(msgs, { category: c }, 'Moved to ' + label(c)) })) },
    allSpam
      ? { icon: 'check', label: 'Not spam', run: () => bulk(msgs, { category: 'inbox' }, 'Moved to Inbox') }
      : { icon: 'spam', label: 'Spam', run: () => bulk(msgs, { category: 'spam' }, 'Moved to Spam') },
    { icon: 'block', label: n === 1 ? 'Block sender' : 'Block senders', run: () => blockSenders(msgs) },
    { sep: true });
  if (!many) items.push({ icon: 'check', label: view.sel.has(m.id) ? 'Deselect' : 'Select', run: () => toggleSel(m.id) });
  items.push({ icon: 'trash', label: msgs.every((x) => x.category === 'trash') ? 'Delete for good' : 'Delete', danger: true, run: () => bulkDelete(msgs) });
  return { items, title: many ? n + ' selected' : (m.subject || '(no subject)') };
}

let menuEl = null;
function closeMenu() {
  if (!menuEl) return;
  menuEl.remove();
  menuEl = null;
  document.removeEventListener('pointerdown', outsideMenu, true);
  window.removeEventListener('resize', closeMenu);
}
function outsideMenu(e) { if (menuEl && !e.target.closest('.ctx')) closeMenu(); }

function mailMenu(m, x, y) {
  closeMenu();
  const { items, title } = mailActions(m);
  const sheet = matchMedia('(max-width: 860px), (pointer: coarse)').matches;
  const list = h('div', { class: 'ctx-items', role: 'menu' });
  const fill = (entries, back) => {
    put(list, back ? h('button', { class: 'ctx-item', onclick: () => fill(items) }, icon('back'), 'Back') : null,
      entries.map((it) => it.sep ? h('div', { class: 'ctx-sep' })
        : h('button', { class: 'ctx-item' + (it.danger ? ' danger' : ''), role: 'menuitem', onclick: () => {
          if (it.sub) { fill(it.sub, true); return; }
          closeMenu(); it.run();
        } }, icon(it.icon), h('span', { class: 'grow' }, it.label), it.sub ? h('span', { class: 'muted' }, '›') : null)));
    const first = list.querySelector('.ctx-item');
    if (first) first.focus({ preventScroll: true });
  };
  fill(items);
  menuEl = h('div', { class: 'ctx' + (sheet ? ' sheet' : ''), tabindex: '-1' }, sheet ? h('div', { class: 'ctx-title' }, title) : null, list);
  menuEl.addEventListener('keydown', (e) => {
    const all = [...menuEl.querySelectorAll('.ctx-item')];
    const i = all.indexOf(document.activeElement);
    if (e.key === 'Escape') { e.preventDefault(); closeMenu(); }
    if (e.key === 'ArrowDown') { e.preventDefault(); (all[i + 1] || all[0]).focus(); }
    if (e.key === 'ArrowUp') { e.preventDefault(); (all[i - 1] || all[all.length - 1]).focus(); }
  });
  document.body.append(menuEl);
  if (!sheet) {
    const r = menuEl.getBoundingClientRect();
    menuEl.style.left = Math.max(8, Math.min(x, innerWidth - r.width - 8)) + 'px';
    menuEl.style.top = Math.max(8, Math.min(y, innerHeight - r.height - 8)) + 'px';
  }
  setTimeout(() => {
    document.addEventListener('pointerdown', outsideMenu, true);
    window.addEventListener('resize', closeMenu);
  });
}

function selectionBar() {
  const msgs = selected();
  const allSeen = msgs.every((x) => x.seen), allStarred = msgs.every((x) => x.starred), allSpam = msgs.length && msgs.every((x) => x.category === 'spam');
  const cats = (me.categories || []).filter((c) => c !== 'sent' && c !== 'starred');
  const move = h('select', { class: 'btn small', style: 'width:auto', title: 'Move to', onchange: (e) => { if (e.target.value) bulk(msgs, { category: e.target.value }, 'Moved to ' + label(e.target.value)); } },
    h('option', { value: '' }, 'Move to…'), cats.map((c) => h('option', { value: c }, label(c))));
  const every = view.sel.size > 0 && view.sel.size === view.messages.length;
  return h('div', { class: 'head selbar' },
    h('button', { class: 'btn small icon ghost', title: 'Cancel (Esc)', onclick: clearSel }, icon('x')),
    h('b', {}, view.sel.size + ' selected'),
    h('button', { class: 'btn small ghost', title: every ? 'Deselect all' : 'Select all', onclick: () => { view.selecting = true; if (every) view.sel.clear(); else for (const m of view.messages) view.sel.add(m.id); drawList(); highlight(); } }, every ? 'None' : 'All'),
    h('span', { class: 'grow' }),
    h('button', { class: 'btn small icon', title: allSeen ? 'Mark as unread' : 'Mark as read', onclick: () => bulk(msgs, { seen: !allSeen }, allSeen ? 'Marked as unread' : 'Marked as read') }, icon('unread')),
    h('button', { class: 'btn small icon', title: allStarred ? 'Remove star' : 'Star', onclick: () => bulk(msgs, { starred: !allStarred }, allStarred ? 'Star removed' : 'Starred') }, icon('starred')),
    allSpam
      ? h('button', { class: 'btn small icon', title: 'Not spam', onclick: () => bulk(msgs, { category: 'inbox' }, 'Moved to Inbox') }, icon('check'))
      : h('button', { class: 'btn small icon', title: 'Spam', onclick: () => bulk(msgs, { category: 'spam' }, 'Moved to Spam') }, icon('spam')),
    move,
    h('button', { class: 'btn small icon danger', title: 'Delete', onclick: () => bulkDelete(msgs) }, icon('trash')));
}

async function emptyFolder() {
  if (!confirm('Delete every message in ' + label(view.category) + ' for good?')) return;
  for (const m of view.messages) await api('DELETE', 'messages/' + m.id + '?permanent=1').catch(() => {});
  loadList(true); refreshCounts();
}

function frameDoc(html, inline, images) {
  const withCid = html.replace(/cid:([^"'\s)>]+)/gi, (m, id) => inline[id] || inline[decodeURIComponent(id)] || m);
  const csp = images
    ? "default-src 'none'; img-src data: https: http:; style-src 'unsafe-inline'; font-src data: https:"
    : "default-src 'none'; img-src data:; style-src 'unsafe-inline'; font-src data:";
  return '<!doctype html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="' + csp + '">' +
    '<base target="_blank"><style>html{color-scheme:light}body{font:14px/1.55 system-ui,sans-serif;color:#1c1917;margin:18px;overflow-wrap:anywhere}img{max-width:100%;height:auto}</style></head><body>' +
    withCid + '</body></html>';
}

async function openMessage(id) {
  if (view.open !== id) view.images = false;
  view.open = id;
  highlight();
  mailEl.classList.add('reading');
  put(readerEl, h('div', { class: 'empty' }, 'Loading…'));
  let r;
  try { r = await api('GET', 'messages/' + id); } catch (e) { put(readerEl, h('div', { class: 'empty' }, e.message)); return; }
  if (view.open !== id) return;
  const m = r.message;
  const listed = view.messages.find((x) => x.id === id);
  if (listed && !listed.seen) { listed.seen = true; drawList(); highlight(); refreshCounts(); }
  const images = view.images || (me.prefs && me.prefs.load_images);
  const remote = r.html && /<img[^>]+src\s*=\s*["']?https?:/i.test(r.html);
  const cats = me.categories || [];
  const move = h('select', { class: 'btn small', style: 'width:auto', title: 'Move to', onchange: async (e) => { await patch(m, { category: e.target.value }); } },
    cats.map((c) => h('option', { value: c, selected: c === m.category }, label(c))));
  const bar = h('div', { class: 'bar' },
    h('button', { class: 'btn small icon ghost back', onclick: () => { location.hash = mailHref(view.category); } }, icon('back')),
    h('button', { class: 'btn small', onclick: () => reply(r, false) }, icon('reply'), 'Reply'),
    h('button', { class: 'btn small', onclick: () => reply(r, true) }, icon('forward'), 'Forward'),
    h('button', { class: 'btn small icon' + (m.starred ? ' star on' : ''), title: m.starred ? 'Unstar' : 'Star', onclick: () => patch(m, { starred: !m.starred }) }, icon('starred')),
    h('button', { class: 'btn small icon', title: 'Mark as unread', onclick: () => patch(m, { seen: false }).then(() => { location.hash = mailHref(view.category); }) }, icon('unread')),
    m.category === 'spam'
      ? h('button', { class: 'btn small', onclick: () => patch(m, { category: 'inbox' }) }, icon('check'), 'Not spam')
      : h('button', { class: 'btn small', onclick: () => patch(m, { category: 'spam' }) }, icon('spam'), 'Spam'),
    move, h('span', { class: 'grow' }),
    h('button', { class: 'btn small icon', title: 'Download .eml', onclick: () => download('messages/' + id + '/raw', id + '.eml') }, icon('download')),
    h('button', { class: 'btn small icon danger', title: m.category === 'trash' ? 'Delete for good' : 'Move to trash', onclick: async () => {
      if (m.category === 'trash' && !confirm('Delete this message for good?')) return;
      const from = m.category;
      await api('DELETE', 'messages/' + id);
      if (from === 'trash') toast('Deleted');
      else undoable('Moved to trash', () => api('PATCH', 'messages/' + id, { category: from }));
      location.hash = mailHref(view.category); loadList(true); refreshCounts();
    } }, icon('trash')));

  const notes = [];
  if (m.category === 'spam' || m.spam_score >= 3) {
    notes.push(h('div', { class: 'note warn' }, icon('spam'), h('div', { class: 'grow' }, h('b', {}, 'Spam score ' + m.spam_score.toFixed(1)),
      m.spam_reasons && m.spam_reasons.length ? h('ul', {}, m.spam_reasons.map((x) => h('li', {}, x))) : null)));
  }
  if (m.list_unsubscribe && m.category !== 'sent') {
    notes.push(h('div', { class: 'note accent' }, icon('newsletters'), h('span', { class: 'grow' }, 'Mailing list from ', h('b', {}, m.from)),
      h('button', { class: 'btn small', onclick: (e) => unsubscribe(m.id, false, e.currentTarget) }, 'Unsubscribe'),
      h('button', { class: 'btn small', onclick: (e) => unsubscribe(m.id, true, e.currentTarget) }, 'Unsubscribe and block')));
  }
  if (m.category === 'spam' && r.html && /<a\s[^>]*href/i.test(r.html)) {
    notes.push(h('div', { class: 'note' }, icon('spam'), h('span', { class: 'grow' }, 'Links in this message ask before they open, because it was sorted as spam.')));
  }
  if (remote && !images) {
    notes.push(h('div', { class: 'note' }, icon('image'), h('span', { class: 'grow' }, 'Remote images are hidden, so the sender cannot see that you opened this.'),
      h('button', { class: 'btn small', onclick: () => { view.images = true; openMessage(id); } }, 'Show images')));
  }
  let body;
  if (r.html) {
    const frame = h('iframe', { sandbox: 'allow-popups allow-popups-to-escape-sandbox', referrerpolicy: 'no-referrer', title: 'Message' });
    frame.srcdoc = frameDoc(m.category === 'spam' ? guardLinks(r.html) : r.html, r.inline || {}, images);
    body = h('div', { class: 'body' }, frame);
  } else {
    body = h('div', { class: 'body' }, h('pre', {}, r.text || ''));
  }
  const hd = r.headers || {};
  const files = (r.attachments || []).length ? h('div', { class: 'files' }, r.attachments.map((a) => fileChip(id, a))) : null;
  put(readerEl, bar, h('div', { class: 'scroll' },
    h('h1', {}, m.subject || '(no subject)'),
    h('div', { class: 'sender' }, avatarEl(m.from, m.from_name || m.from),
      h('div', { class: 'meta' }, h('div', {}, h('b', {}, m.from_name || m.from), ' ', m.from_name ? h('span', { class: 'muted' }, '<' + m.from + '>') : null),
        h('div', { class: 'muted' }, 'To ', hd.to || m.to || m.mailbox, hd.cc ? ', cc ' + hd.cc : '')),
      h('span', { class: 'muted', style: 'font-size:12.5px;white-space:nowrap' }, fmtFull(m.received))),
    notes, files, body));
}

async function patch(m, change) {
  try {
    const before = {};
    for (const k of Object.keys(change)) before[k] = m[k];
    const updated = await api('PATCH', 'messages/' + m.id, change);
    Object.assign(m, updated);
    if (change.category && change.category !== view.category) {
      undoable('Moved to ' + label(change.category), () => api('PATCH', 'messages/' + m.id, before));
      location.hash = mailHref(view.category);
      loadList(true);
    } else {
      const i = view.messages.findIndex((x) => x.id === m.id);
      if (i >= 0) view.messages[i] = updated;
      drawList();
      if (change.starred !== undefined) openMessage(m.id);
    }
    refreshCounts();
  } catch (e) { toast(e.message, true); }
}

async function unsubscribe(messageId, block, btn) {
  if (btn) btn.disabled = true;
  try {
    const r = await api('POST', 'newsletters/unsubscribe', { message_id: messageId, block });
    if (r.method === 'link' && r.url) { window.open(r.url, '_blank', 'noopener,noreferrer'); toast('The sender wants you to confirm on their page'); }
    else toast(r.method === 'one-click' ? 'Unsubscribed' : 'Unsubscribe mail sent');
    if (block) toast('Sender blocked, their mail now goes to Trash');
    me = await api('GET', 'me');
    return r;
  } catch (e) { toast(e.message, true); } finally { if (btn) btn.disabled = false; }
}

// ---------- compose ----------

function reply(r, forward) {
  const m = r.message, hd = r.headers || {};
  const quoted = (r.text || '').split('\n').map((l) => '> ' + l).join('\n');
  const when = fmtFull(m.received);
  const via = (me.accounts || []).find((a) => a.email === m.account) || (me.shared || []).find((s) => s.email === m.mailbox);
  const account = via ? via.id : undefined;
  if (forward) {
    compose({ account, subject: /^fwd?:/i.test(m.subject) ? m.subject : 'Fwd: ' + m.subject,
      text: '\n\n---------- Forwarded message ----------\nFrom: ' + (hd.from || m.from) + '\nDate: ' + when + '\nSubject: ' + m.subject + '\nTo: ' + (hd.to || '') + '\n\n' + (r.text || '') });
  } else {
    compose({ account, to: hd.reply_to || hd.from || m.from, subject: /^re:/i.test(m.subject) ? m.subject : 'Re: ' + m.subject,
      text: '\n\nOn ' + when + ', ' + (m.from_name || m.from) + ' wrote:\n' + quoted, in_reply_to: hd.message_id });
  }
}

function compose(pre) {
  pre = pre || {};
  if (shell) shell.classList.remove('drawer');
  const files = [];
  const to = recipients(pre.to, 'Add people, press Enter after each');
  const cc = recipients('', '');
  const bcc = recipients('', '');
  const ccLine = h('div', { class: 'line hide' }, h('span', {}, 'Cc'), cc.el);
  const bccLine = h('div', { class: 'line hide' }, h('span', {}, 'Bcc'), bcc.el);
  const subject = h('input', { value: pre.subject || '' });
  // A domain signature is added by the server and replaces the personal one.
  const domainSig = me.domain_signature || '';
  const sigHtml = !domainSig && me.prefs && me.prefs.signature_html ? me.prefs.signature_html : '';
  const sig = !domainSig && !sigHtml && me.prefs && me.prefs.signature ? '\n\n-- \n' + me.prefs.signature : '';
  const text = h('textarea', {}, (pre.text !== undefined ? sig + pre.text : sig));
  const withSig = h('input', { type: 'checkbox', checked: true });
  const sigPreview = sigHtml ? h('div', { class: 'sig-preview' },
    h('label', { class: 'check', style: 'margin:0 0 6px' }, withSig, 'Signature'), h('div', { class: 'sig-body' })) : null;
  if (sigPreview) sigPreview.querySelector('.sig-body').innerHTML = sigHtml;
  const teamSig = domainSig ? h('div', { class: 'sig-preview' },
    h('div', { class: 'muted', style: 'font-size:12px;margin-bottom:6px' }, 'Team signature, added when the mail goes out'), h('div', { class: 'sig-body' })) : null;
  if (teamSig) teamSig.querySelector('.sig-body').innerHTML = domainSig;
  const chips = h('div', { class: 'chips' });
  const picker = h('input', { type: 'file', multiple: true, class: 'hide' });
  const drawChips = () => put(chips, ...files.map((f, i) => h('span', { class: 'chip' }, icon('clip'), f.filename, h('span', { class: 'muted' }, fmtSize(f.size)),
    h('button', { type: 'button', title: 'Remove', onclick: () => { files.splice(i, 1); drawChips(); } }, icon('x')))));
  const addFiles = (list) => {
    for (const f of list || []) {
      if (!f || f.size === 0 && !f.type) continue;
      const name = f.name && f.name !== 'image.png' ? f.name : 'pasted-' + new Date().toISOString().slice(0, 19).replace(/[:T]/g, '-') + '.' + ((f.type || 'image/png').split('/')[1] || 'bin');
      const reader = new FileReader();
      reader.onload = () => { files.push({ filename: name, content_type: f.type || 'application/octet-stream', data: String(reader.result).split(',')[1] || '', size: f.size }); drawChips(); };
      reader.readAsDataURL(f);
    }
  };
  picker.addEventListener('change', () => { addFiles(picker.files); picker.value = ''; });
  text.addEventListener('paste', (e) => {
    const pasted = [...(e.clipboardData ? e.clipboardData.files : [])];
    if (pasted.length) { e.preventDefault(); addFiles(pasted); }
  });
  const own = (me.user.name ? me.user.name + ' ' : '') + '<' + me.user.address + '>';
  const external = (me.accounts || []).filter((a) => a.enabled);
  const shared = me.shared || [];
  if (!pre.account && view.mailbox) {
    const s = shared.find((x) => x.email === view.mailbox);
    if (s) pre.account = s.id;
  }
  const fromSelect = h('select', {}, h('option', { value: '' }, own),
    external.map((a) => h('option', { value: a.id, selected: pre.account === a.id }, a.email + ' (' + providerName(a.provider) + ')')),
    shared.map((s) => h('option', { value: s.id, selected: pre.account === s.id }, s.email + ' (shared)')));
  if (shared.length) external.push(...shared);
  if (!external.length) fromSelect.disabled = true;
  const asNote = h('div', { class: 'note accent hide', style: 'margin:0 0 10px' });
  const sendingAs = () => fromSelect.value.startsWith('as:') ? fromSelect.value.slice(3) : null;
  fromSelect.addEventListener('change', () => {
    const as = sendingAs();
    if (teamSig) teamSig.classList.toggle('hide', !!fromSelect.value);
    asNote.classList.toggle('hide', !as);
    if (as) put(asNote, h('div', { class: 'grow' }, 'You write as ', h('b', {}, as), '. The mail gets their signature, lands in their Sent folder and is recorded in the send-as log.'));
  });
  // Admins may send as any other account; the server checks this again.
  if (me.user.admin) {
    api('GET', 'admin/users').then((users) => {
      const others = users.filter((u) => u.address !== me.user.address && !u.disabled);
      if (!others.length) return;
      fromSelect.append(h('optgroup', { label: 'Send as (admin)' }, others.map((u) => h('option', { value: 'as:' + u.address }, (u.name ? u.name + ' <' + u.address + '>' : u.address)))));
      fromSelect.disabled = false;
    }).catch(() => {});
  }
  const send = h('button', { class: 'btn primary' }, icon('sent'), 'Send');
  const close = () => overlay.remove();
  const overlay = h('div', { class: 'overlay', onclick: (e) => { if (e.target === overlay && confirm('Discard this message?')) close(); } },
    h('div', { class: 'sheet', role: 'dialog', 'aria-label': 'New message' },
      h('header', {}, h('b', {}, pre.subject ? pre.subject : 'New message'), h('button', { class: 'btn small icon ghost', title: 'Close', onclick: close }, icon('x'))),
      h('div', { class: 'form' },
        h('label', { class: 'line' }, h('span', {}, 'From'), fromSelect), asNote,
        h('div', { class: 'line' }, h('span', {}, 'To'), h('div', { class: 'row', style: 'flex-wrap:nowrap;align-items:start' }, h('div', { class: 'grow' }, to.el),
          h('button', { class: 'btn small ghost', type: 'button', onclick: () => { ccLine.classList.remove('hide'); bccLine.classList.remove('hide'); cc.focus(); } }, 'Cc/Bcc'))),
        ccLine, bccLine,
        h('label', { class: 'line' }, h('span', {}, 'Subject'), subject),
        text, sigPreview, teamSig, chips, picker),
      h('footer', {}, send, h('button', { class: 'btn', type: 'button', onclick: () => picker.click() }, icon('clip'), 'Attach'),
        h('span', { class: 'grow' }), h('span', { class: 'muted', style: 'font-size:12px' }, 'Ctrl+Enter sends'))));
  const doSend = busy(send, async () => {
    const body = { to: to.values(), cc: cc.values(), bcc: bcc.values(), subject: subject.value, text: text.value,
      attachments: files.map(({ filename, content_type, data }) => ({ filename, content_type, data })) };
    if (sigHtml && withSig.checked && !sendingAs()) {
      const esc = (s) => s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
      const sigText = sigPreview.querySelector('.sig-body').innerText;
      body.html = '<div style="white-space:pre-wrap">' + esc(text.value) + '</div><br><div>-- </div>' + sigHtml;
      body.text = text.value + '\n\n-- \n' + sigText;
    }
    if (pre.in_reply_to) body.in_reply_to = pre.in_reply_to;
    if (sendingAs()) body.from = sendingAs(); else if (fromSelect.value) body.account = fromSelect.value;
    if (!body.to.length && !body.cc.length && !body.bcc.length) throw new Error('Add a recipient');
    // Hold the message for a few seconds so Undo can bring the window back unchanged.
    overlay.style.display = 'none';
    let cancelled = false;
    const pending = toast('Sending…', false, { label: 'Undo', ms: 6000, run: () => { cancelled = true; overlay.style.display = ''; text.focus(); } });
    await new Promise((res) => setTimeout(res, 6000));
    if (cancelled) return;
    pending.remove();
    try {
      await api('POST', 'send', body);
    } catch (e) {
      overlay.style.display = '';
      throw e;
    }
    toast('Sent');
    close();
    if (view.category === 'sent') loadList(true);
    refreshCounts();
  });
  send.addEventListener('click', doSend);
  overlay.addEventListener('keydown', (e) => {
    if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) doSend(e);
    if (e.key === 'Escape') close();
  });
  const sheet = overlay.querySelector('.sheet');
  sheet.append(h('div', { class: 'dropzone' }, icon('clip'), 'Drop files to attach'));
  let depth = 0;
  sheet.addEventListener('dragenter', (e) => { if (hasFiles(e)) { e.preventDefault(); depth++; sheet.classList.add('dropping'); } });
  sheet.addEventListener('dragover', (e) => { if (hasFiles(e)) e.preventDefault(); });
  sheet.addEventListener('dragleave', () => { depth = Math.max(0, depth - 1); if (!depth) sheet.classList.remove('dropping'); });
  sheet.addEventListener('drop', (e) => {
    if (!hasFiles(e)) return;
    e.preventDefault();
    e.stopPropagation();
    depth = 0;
    sheet.classList.remove('dropping');
    addFiles(e.dataTransfer.files);
  });
  document.body.append(overlay);
  addFiles(pre.files);
  if (pre.to) text.focus(); else to.focus();
  if (pre.to) text.setSelectionRange(0, 0);
}

/// Address field that turns each entry into a removable chip.
function recipients(initial, placeholder) {
  const list = [];
  const input = h('input', { class: 'rcpt-input', placeholder, autocomplete: 'email', spellcheck: 'false' });
  const box = h('div', { class: 'rcpts', onclick: (e) => { if (e.target === box) input.focus(); } });
  const valid = (v) => /^[^\s@<>]+@[^\s@<>]+\.[^\s@<>]+$/.test((v.match(/<([^>]+)>/) || [, v])[1].trim());
  const draw = () => {
    put(box, list.map((v, i) => h('span', { class: 'chip rcpt' + (valid(v) ? '' : ' bad'), title: valid(v) ? v : 'Not a valid address' }, v,
      h('button', { type: 'button', title: 'Remove', onclick: () => { list.splice(i, 1); draw(); input.focus(); } }, icon('x')))), input);
    input.placeholder = list.length ? '' : placeholder;
  };
  const commit = (text) => {
    const parts = (text || '').split(/[,;\n]+/).map((s) => s.trim()).filter(Boolean);
    for (const p of parts) if (!list.includes(p)) list.push(p);
    if (parts.length) draw();
    return parts.length > 0;
  };
  input.addEventListener('keydown', (e) => {
    if (['Enter', ',', ';', 'Tab'].includes(e.key) && input.value.trim()) {
      if (e.key !== 'Tab' || input.value.includes('@')) e.preventDefault();
      if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) { commit(input.value); input.value = ''; return; }
      commit(input.value); input.value = ''; input.focus();
    } else if (e.key === 'Enter' && !e.ctrlKey && !e.metaKey) {
      e.preventDefault();
    } else if (e.key === 'Backspace' && !input.value && list.length) {
      list.pop(); draw(); input.focus();
    }
  });
  input.addEventListener('paste', (e) => {
    const text = e.clipboardData && e.clipboardData.getData('text');
    if (text && /[,;\n]/.test(text)) { e.preventDefault(); commit(text); }
  });
  input.addEventListener('blur', () => { if (commit(input.value)) input.value = ''; });
  commit(initial);
  draw();
  return {
    el: box,
    values: () => { commit(input.value); input.value = ''; return list.slice(); },
    focus: () => input.focus(),
  };
}

function hasFiles(e) {
  return !!e.dataTransfer && [...e.dataTransfer.types].includes('Files');
}

// Files dropped anywhere outside the compose window start a new message with them attached.
let pageDrag = 0;
window.addEventListener('dragenter', (e) => {
  if (!me || !me.user.address || !hasFiles(e) || document.querySelector('.overlay')) return;
  pageDrag++;
  document.body.classList.add('page-drop');
});
window.addEventListener('dragleave', () => { pageDrag = Math.max(0, pageDrag - 1); if (!pageDrag) document.body.classList.remove('page-drop'); });
window.addEventListener('dragover', (e) => { if (hasFiles(e)) e.preventDefault(); });
window.addEventListener('drop', (e) => {
  if (!hasFiles(e)) return;
  e.preventDefault();
  pageDrag = 0;
  document.body.classList.remove('page-drop');
  if (me && me.user.address && !document.querySelector('.overlay')) compose({ files: [...e.dataTransfer.files] });
});

// ---------- pages ----------

function page(title, lead, ...content) {
  if (mailEl) mailEl = null;
  put(main, h('div', { class: 'page' }, h('h1', {}, title), lead ? h('p', { class: 'lead' }, lead) : null, ...content));
  main.scrollTop = 0;
}

async function pageNewsletters() {
  page('Unsubscribe', 'Every mailing list that writes to you, by sender. Unsubscribing uses the one-click method when the sender offers it.', h('p', { class: 'muted' }, 'Loading…'));
  let r;
  try { r = await api('GET', 'newsletters'); } catch (e) { toast(e.message, true); return; }
  const blocked = new Set((me.prefs.blocked || []).map((x) => x.toLowerCase()));
  const toggleBlock = async (sender, on) => {
    const p = Object.assign({}, me.prefs);
    p.blocked = on ? [...(p.blocked || []), sender] : (p.blocked || []).filter((b) => b.toLowerCase() !== sender);
    const res = await api('PUT', 'me/prefs', p);
    me.prefs = res.prefs;
    toast(on ? 'Blocked, their mail goes to Trash' : 'Unblocked', false, { label: 'Undo', run: () => toggleBlock(sender, !on) });
    pageNewsletters();
  };
  const rows = r.senders.map((s) => h('tr', {},
    h('td', {}, h('div', {}, h('b', {}, s.name || s.sender)), h('div', { class: 'muted', style: 'font-size:12.5px' }, s.sender)),
    h('td', {}, h('div', { style: 'max-width:340px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap' }, s.last_subject), h('div', { class: 'muted', style: 'font-size:12px' }, fmtTime(s.last_received))),
    h('td', {}, h('span', { class: 'badge' }, s.count)),
    h('td', {}, s.unsubscribed ? h('span', { class: 'badge good' }, 'unsubscribed') : s.one_click ? h('span', { class: 'badge accent' }, 'one-click') : null,
      ' ', blocked.has(s.sender) || s.blocked ? h('span', { class: 'badge warn' }, 'blocked') : null),
    h('td', { class: 'actions' },
      s.can_unsubscribe && !s.unsubscribed ? h('button', { class: 'btn small', onclick: async (e) => { if (await unsubscribe(s.message_id, false, e.currentTarget)) pageNewsletters(); } }, 'Unsubscribe') : null, ' ',
      blocked.has(s.sender) || s.blocked
        ? h('button', { class: 'btn small', onclick: () => toggleBlock(s.sender, false) }, 'Unblock')
        : h('button', { class: 'btn small danger', onclick: () => toggleBlock(s.sender, true) }, icon('block'), 'Block'))));
  page('Unsubscribe', 'Every mailing list that writes to you, by sender. Unsubscribing uses the one-click method when the sender offers it.',
    r.senders.length
      ? h('div', { class: 'section tablewrap' }, h('table', {}, h('thead', {}, h('tr', {}, h('th', {}, 'Sender'), h('th', {}, 'Latest'), h('th', {}, 'Mails'), h('th', {}, ''), h('th', {}, ''))), h('tbody', {}, rows)))
      : h('div', { class: 'section empty' }, bird('read'), 'No mailing lists yet.'));
}

function chipEditor(list, placeholder, onChange) {
  const box = h('div', {});
  const input = h('input', { placeholder });
  const draw = () => put(box, 
    h('div', { class: 'chips', style: 'margin-bottom:10px' }, list.map((v, i) => h('span', { class: 'chip' }, v, h('button', { type: 'button', title: 'Remove', onclick: () => { list.splice(i, 1); draw(); onChange && onChange(); } }, icon('x'))))),
    h('form', { class: 'row', onsubmit: (e) => { e.preventDefault(); const v = input.value.trim(); if (v && !list.includes(v)) { list.push(v); input.value = ''; draw(); onChange && onChange(); } } },
      h('div', { class: 'grow' }, input), h('button', { class: 'btn', type: 'submit' }, icon('plus'), 'Add')));
  draw();
  return box;
}

async function pageSettings() {
  const p = JSON.parse(JSON.stringify(me.prefs || {}));
  p.categories = p.categories || []; p.rules = p.rules || []; p.blocked = p.blocked || [];
  const savePrefs = async () => { const r = await api('PUT', 'me/prefs', p); me.prefs = r.prefs; me.categories = r.categories; drawNav(); toast('Saved'); };

  const name = h('input', { value: me.user.name || '' });
  const saveName = h('button', { class: 'btn' }, 'Save');
  saveName.addEventListener('click', busy(saveName, async () => { const u = await api('PUT', 'me', { name: name.value }); me.user.name = u.name; renderShellKeep(); toast('Saved'); }));

  const cur = h('input', { type: 'password', autocomplete: 'current-password' });
  const neu = h('input', { type: 'password', autocomplete: 'new-password' });
  const savePw = h('button', { class: 'btn' }, 'Change password');
  savePw.addEventListener('click', busy(savePw, async () => {
    const r = await api('POST', 'me/password', { current: cur.value, new: neu.value });
    token = r.token; local.set('wren.token', token); cur.value = ''; neu.value = ''; toast('Password changed, other sessions were logged out');
  }));

  const theme = local.get('wren.theme') || 'system';
  const seg = h('div', { class: 'segmented' }, ['system', 'light', 'dark'].map((t) => h('button', { class: t === theme ? 'on' : '', onclick: () => { local.set('wren.theme', t === 'system' ? null : t); applyTheme(); pageSettings(); } }, t[0].toUpperCase() + t.slice(1))));

  const images = h('input', { type: 'checkbox', checked: p.load_images, onchange: (e) => { p.load_images = e.target.checked; } });
  const signature = signatureEditor(p.signature_html || escapeHtml(p.signature || '').replace(/\n/g, '<br>'));
  const saveReading = h('button', { class: 'btn' }, 'Save');
  saveReading.addEventListener('click', busy(saveReading, async () => {
    p.signature_html = signature.html();
    p.signature = signature.text();
    await savePrefs();
  }));

  const avatarBox = h('div', { class: 'row', style: 'gap:16px' });
  const drawAvatar = () => {
    const pickPic = h('input', { type: 'file', accept: 'image/*', class: 'hide' });
    pickPic.addEventListener('change', async () => {
      const f = pickPic.files[0];
      if (!f) return;
      try {
        const data = await squareImage(f, 256);
        await api('PUT', 'me/avatar', { content_type: 'image/jpeg', data });
        avatarCache.delete(me.user.address);
        me.has_avatar = true;
        toast('Profile picture saved');
        renderShellKeep();
      } catch (e) { toast(e.message, true); }
    });
    const shareIt = h('input', { type: 'checkbox', checked: p.avatar_public, onchange: async (e) => { p.avatar_public = e.target.checked; await savePrefs(); } });
    put(avatarBox, avatarEl(me.user.address, me.user.name || me.user.address, 72),
      h('div', { style: 'display:grid;gap:8px' },
        h('div', { class: 'row' }, h('button', { class: 'btn', onclick: () => pickPic.click() }, icon('image'), me.has_avatar ? 'Change picture' : 'Upload picture'),
          me.has_avatar ? h('button', { class: 'btn danger', onclick: async () => { await api('DELETE', 'me/avatar'); avatarCache.delete(me.user.address); me.has_avatar = false; renderShellKeep(); } }, 'Remove') : null),
        h('label', { class: 'check', style: 'margin:0' }, shareIt, 'Show it to other wren servers I write to'),
        pickPic));
  };
  drawAvatar();

  const allCats = () => ['inbox', 'newsletters', 'notifications', 'spam', 'sent', 'trash', ...p.categories];
  const rulesBox = h('div', {});
  const drawRules = () => put(rulesBox, 
    ...p.rules.map((r, i) => h('div', { class: 'row', style: 'margin-bottom:8px' },
      h('select', { style: 'width:120px', onchange: (e) => { r.field = e.target.value; } }, ['from', 'to', 'subject'].map((f) => h('option', { value: f, selected: r.field === f }, f))),
      h('span', { class: 'muted' }, 'contains'),
      h('div', { class: 'grow' }, h('input', { value: r.contains, oninput: (e) => { r.contains = e.target.value; } })),
      h('span', { class: 'muted' }, 'goes to'),
      h('select', { style: 'width:160px', onchange: (e) => { r.category = e.target.value; } }, allCats().map((c) => h('option', { value: c, selected: r.category === c }, label(c)))),
      h('button', { class: 'btn small icon ghost', title: 'Remove', onclick: () => { p.rules.splice(i, 1); drawRules(); } }, icon('x')))),
    h('button', { class: 'btn small', onclick: () => { p.rules.push({ field: 'from', contains: '', category: p.categories[0] || 'inbox' }); drawRules(); } }, icon('plus'), 'Add rule'));
  drawRules();
  const saveSorting = h('button', { class: 'btn primary' }, 'Save sorting');
  saveSorting.addEventListener('click', busy(saveSorting, savePrefs));

  const tokensBox = h('div', {});
  const drawTokens = async (fresh) => {
    const list = await api('GET', 'me/tokens');
    const tokenName = h('input', { placeholder: 'What is it for?' });
    const create = h('button', { class: 'btn' }, icon('key'), 'Create token');
    create.addEventListener('click', busy(create, async () => { const r = await api('POST', 'me/tokens', { name: tokenName.value || 'token' }); drawTokens(r.token); }));
    put(tokensBox, 
      fresh ? h('div', { class: 'note accent', style: 'margin-bottom:12px' }, h('div', { class: 'grow' }, h('b', {}, 'Copy this token now, it is shown only once.'), copyBox(fresh))) : null,
      list.length ? h('table', {}, h('tbody', {}, list.map((t) => h('tr', {}, h('td', {}, t.name), h('td', { class: 'muted' }, fmtFull(t.created)),
        h('td', { class: 'actions' }, h('button', { class: 'btn small danger', onclick: async () => { await api('DELETE', 'me/tokens/' + t.id); drawTokens(); } }, 'Revoke')))))) : h('p', { class: 'muted' }, 'No tokens yet.'),
      h('div', { class: 'row', style: 'margin-top:12px' }, h('div', { class: 'grow' }, tokenName), create));
  };
  drawTokens();

  page('Settings', null,
    h('div', { class: 'section' }, h('h3', {}, 'Profile'), avatarBox, h('div', { class: 'row', style: 'margin-top:16px' }, h('label', { class: 'field grow', style: 'margin:0' }, h('span', {}, 'Name shown to recipients'), name), h('div', { style: 'align-self:end' }, saveName))),
    h('div', { class: 'section' }, h('h3', {}, 'Password'), h('div', { class: 'grid2' }, h('label', { class: 'field' }, h('span', {}, 'Current'), cur), h('label', { class: 'field' }, h('span', {}, 'New'), neu)), savePw),
    h('div', { class: 'section' }, h('h3', {}, 'Appearance'), seg),
    h('div', { class: 'section' }, h('h3', {}, 'Reading and writing'), h('label', { class: 'check' }, images, 'Always load remote images'),
      h('div', { class: 'field' }, h('span', {}, 'Signature'), signature.el,
        me.domain_signature ? h('small', {}, 'Your domain adds a team signature to the mail you send from here, so this one is left out.') : null), saveReading),
    h('div', { class: 'section' }, h('h3', {}, 'Categories'), h('p', {}, 'Your own categories next to Inbox, Newsletters and the rest.'), chipEditor(p.categories, 'e.g. Work'),
      h('h3', { style: 'margin-top:18px' }, 'Rules'), h('p', {}, 'Checked in order when mail arrives. The first match wins.'), rulesBox,
      h('h3', { style: 'margin-top:18px' }, 'Blocked senders'), h('p', {}, 'An address, or a domain such as @shop.example. Their mail goes to Trash.'), chipEditor(p.blocked, 'spam@shop.example or @shop.example'),
      h('div', { style: 'margin-top:14px' }, saveSorting)),
    accountsSection(),
    h('div', { class: 'section' }, h('h3', {}, 'API tokens'), h('p', {}, 'For scripts that send or read your mail over the API. See docs/api.md in the repository.'), tokensBox));
}

const PROVIDERS = {
  gmail: { name: 'Gmail', help: 'Turn on 2-step verification for your Google account, then create an app password at myaccount.google.com/apppasswords and paste it here.' },
  icloud: { name: 'iCloud', help: 'Create an app-specific password at account.apple.com under Sign-In and Security, and use your iCloud address.' },
  proton: { name: 'Proton', help: 'Proton has no direct IMAP. Install Proton Mail Bridge on the machine that runs wren, sign in there, and use the password the Bridge shows.' },
  outlook: { name: 'Outlook', help: 'Microsoft only allows OAuth sign-in for Outlook.com and Hotmail, which wren does not support. Forward your Outlook mail to your wren address instead (Outlook settings > Mail > Forwarding).', blocked: true },
  yahoo: { name: 'Yahoo', help: 'Create an app password in your Yahoo account security settings.' },
  gmx: { name: 'GMX', help: 'Allow IMAP access in the GMX settings under POP3 & IMAP, then use your normal password.' },
  webde: { name: 'WEB.DE', help: 'Allow IMAP access in the WEB.DE settings under POP3 & IMAP, then use your normal password.' },
  other: { name: 'Other (IMAP)', help: 'Any provider with IMAP and SMTP. Enter the servers from your provider’s help page.' },
};
const providerName = (p) => (PROVIDERS[p] || PROVIDERS.other).name;
function viaName(email) {
  const acc = (me.accounts || []).find((a) => a.email === email);
  return acc ? providerName(acc.provider) : email;
}

/// Who may use a shared account: everyone, or the listed addresses.
function accessEditor(target, users) {
  const everyone = h('input', { type: 'checkbox', checked: target.everyone, onchange: (e) => { target.everyone = e.target.checked; members.classList.toggle('hide', target.everyone); } });
  target.members = target.members || [];
  const pick = h('select', { style: 'width:auto' }, h('option', { value: '' }, 'Add a person…'),
    users.map((u) => h('option', { value: u.address }, u.name ? u.name + ' <' + u.address + '>' : u.address)));
  const chips = h('div', { class: 'chips', style: 'margin:8px 0' });
  const drawChips = () => put(chips, target.members.map((m, i) => h('span', { class: 'chip' }, m,
    h('button', { type: 'button', title: 'Remove', onclick: () => { target.members.splice(i, 1); drawChips(); } }, icon('x')))));
  pick.addEventListener('change', () => { if (pick.value && !target.members.includes(pick.value)) target.members.push(pick.value); pick.value = ''; drawChips(); });
  drawChips();
  const members = h('div', { class: target.everyone ? 'hide' : '' }, chips, pick);
  return h('div', { class: 'field' }, h('span', {}, 'Access'), h('label', { class: 'check', style: 'margin:0' }, everyone, 'Everyone on this server'), members);
}

function accountsSection(shared) {
  const base = shared ? 'admin/shared' : 'me/accounts';
  const box = h('div', {});
  const draw = async () => {
    let list = [];
    let users = [];
    try {
      list = await api('GET', base);
      if (shared) users = await api('GET', 'admin/users');
    } catch (e) { toast(e.message, true); }
    if (!shared) me.accounts = list;
    const access = { everyone: true, members: [] };
    const provider = h('select', {}, Object.entries(PROVIDERS).map(([k, v]) => h('option', { value: k }, v.name)));
    const help = h('p', { class: 'muted', style: 'margin:4px 0 12px' });
    const email = h('input', { type: 'email', placeholder: 'you@gmail.com', autocomplete: 'off' });
    const user = h('input', { placeholder: 'only if it differs from the address', autocomplete: 'off' });
    const pass = h('input', { type: 'password', autocomplete: 'new-password' });
    const imapHost = h('input', { placeholder: 'imap.example.com' });
    const imapPort = h('input', { type: 'number', value: 993 });
    const smtpHost = h('input', { placeholder: 'smtp.example.com' });
    const smtpPort = h('input', { type: 'number', value: 465 });
    const manual = h('div', { class: 'grid2 hide' },
      h('label', { class: 'field' }, h('span', {}, 'IMAP server'), imapHost), h('label', { class: 'field' }, h('span', {}, 'IMAP port (TLS)'), imapPort),
      h('label', { class: 'field' }, h('span', {}, 'SMTP server'), smtpHost), h('label', { class: 'field' }, h('span', {}, 'SMTP port (465 TLS, 587 STARTTLS)'), smtpPort));
    const connect = h('button', { class: 'btn primary' }, 'Connect');
    const sync = () => {
      const p = PROVIDERS[provider.value];
      help.textContent = p.help;
      manual.classList.toggle('hide', provider.value !== 'other');
      connect.disabled = !!p.blocked;
    };
    provider.addEventListener('change', sync);
    sync();
    connect.addEventListener('click', busy(connect, async () => {
      const body = { provider: provider.value, email: email.value, username: user.value, password: pass.value };
      if (provider.value === 'other') {
        const sp = Number(smtpPort.value);
        Object.assign(body, { imap_host: imapHost.value, imap_port: Number(imapPort.value), imap_security: 'tls',
          smtp_host: smtpHost.value, smtp_port: sp, smtp_security: sp === 587 ? 'starttls' : 'tls' });
      }
      if (shared) Object.assign(body, { everyone: access.everyone, members: access.members });
      await api('POST', base, body);
      toast('Connected, fetching the latest 50 messages');
      if (shared) me.shared = await api('GET', 'shared').catch(() => me.shared);
      draw();
      setTimeout(() => { refreshCounts(); if (mailEl) loadList(true); }, 4000);
    }));
    put(box,
      list.length ? h('table', { style: 'margin-bottom:16px' }, h('tbody', {}, list.map((a) => h('tr', {},
        h('td', {}, h('b', {}, a.email), h('div', { class: 'muted', style: 'font-size:12px' }, providerName(a.provider) + ' · ' + a.imap_host),
          shared ? h('div', { class: 'muted', style: 'font-size:12px' }, a.everyone ? 'everyone' : (a.members || []).join(', ') || 'nobody yet') : null),
        h('td', { style: 'font-size:12.5px' }, a.last_error ? h('span', { class: 'badge warn', title: a.last_error }, 'error') : h('span', { class: 'badge good' }, 'ok'),
          ' ', h('span', { class: 'muted' }, a.last_sync ? 'checked ' + fmtTime(a.last_sync) : 'not checked yet', ' · ' + a.imported + ' fetched'),
          a.last_error ? h('div', { class: 'muted', style: 'font-size:12px;overflow-wrap:anywhere' }, a.last_error) : null),
        h('td', { class: 'actions' },
          shared ? h('button', { class: 'btn small', onclick: (e) => {
            const row = e.currentTarget.closest('tr');
            const edit = { everyone: a.everyone, members: (a.members || []).slice() };
            const save = h('button', { class: 'btn small primary' }, 'Save access');
            save.addEventListener('click', busy(save, async () => { await api('PATCH', 'admin/shared/' + a.id, edit); toast('Access saved'); me.shared = await api('GET', 'shared').catch(() => me.shared); drawNav(); draw(); }));
            row.after(h('tr', {}, h('td', { colspan: 3 }, accessEditor(edit, users), save)));
            e.currentTarget.disabled = true;
          } }, 'Access') : null, ' ',
          h('button', { class: 'btn small', onclick: async (e) => { const b = e.currentTarget; b.disabled = true; try { const r = await api('POST', base + '/' + a.id + '/sync'); toast(r.fetched ? r.fetched + ' new' : 'No new mail'); draw(); refreshCounts(); } catch (er) { toast(er.message, true); draw(); } finally { b.disabled = false; } } }, icon('refresh'), 'Fetch now'), ' ',
          h('button', { class: 'btn small danger', onclick: async () => { if (!confirm('Disconnect ' + a.email + '? Mail already fetched stays.')) return; await api('DELETE', base + '/' + a.id); if (shared) { me.shared = await api('GET', 'shared').catch(() => me.shared); drawNav(); } draw(); } }, 'Remove')))))) : null,
      h('div', { class: 'grid2' }, h('label', { class: 'field' }, h('span', {}, 'Provider'), provider), h('div', {})),
      help,
      h('div', { class: 'grid2' },
        h('label', { class: 'field' }, h('span', {}, 'Address'), email),
        h('label', { class: 'field' }, h('span', {}, 'App password'), pass),
        h('label', { class: 'field' }, h('span', {}, 'Login name'), user)),
      manual, shared ? accessEditor(access, users) : null, connect);
  };
  draw();
  if (shared) return box;
  return h('div', { class: 'section' }, h('h3', {}, 'Other mail accounts'),
    h('p', {}, 'Only for you. wren fetches new mail from these accounts every two minutes and sorts it like the rest. You can also send from them.'), box);
}

function adminShared() {
  page('Shared accounts', 'Mailboxes for a team, such as info@ or a shared Gmail. Connect them once here and pick who may read and send from them. They appear for those people under Shared in the sidebar.',
    h('div', { class: 'section' }, accountsSection(true)));
}

function renderShellKeep() { const hash = location.hash; renderShell(); location.hash = hash; route(); }

// ---------- admin ----------

let adminSettings = null;
async function loadAdminSettings() { adminSettings = await api('GET', 'admin/settings'); return adminSettings; }
async function saveAdminSettings() { adminSettings = await api('PUT', 'admin/settings', adminSettings); toast('Saved'); return adminSettings; }

async function pageAdmin(sub) {
  try {
    if (sub === 'overview') return await adminOverview();
    if (sub === 'users') return await adminUsers();
    if (sub === 'domains') return await adminDomains();
    if (sub === 'signature') return await adminSignature();
    if (sub === 'delivery') return await adminDelivery();
    if (sub === 'spam') return await adminSpam();
    if (sub === 'webhooks') return await adminWebhooks();
    if (sub === 'queue') return await adminQueue();
    if (sub === 'shared') return adminShared();
  } catch (e) { toast(e.message, true); }
}

function fmtUptime(s) { const d = Math.floor(s / 86400), hh = Math.floor(s % 86400 / 3600), mm = Math.floor(s % 3600 / 60); return d ? d + 'd ' + hh + 'h' : hh ? hh + 'h ' + mm + 'm' : mm + 'm'; }

function updateSection(u) {
  const box = h('div', { class: 'section' });
  const draw = () => {
    const parts = [h('h3', {}, 'Updates')];
    if (u.latest) {
      parts.push(h('p', {}, h('b', {}, 'wren ' + u.latest.version + ' is available. '), 'This server runs ' + u.current + '.'));
      if (u.latest.notes) parts.push(h('pre', { class: 'notes' }, u.latest.notes));
      const row = h('div', { class: 'row' });
      if (u.install === 'docker') {
        parts.push(h('p', { class: 'muted' }, 'wren runs in Docker. Pull the new image and restart the container:'), h('pre', { class: 'mono' }, 'docker compose pull && docker compose up -d'));
      } else if (u.can_apply) {
        const go = h('button', { class: 'btn primary' }, icon('download'), u.applying ? 'Updating…' : 'Update to ' + u.latest.version);
        go.disabled = u.applying;
        go.addEventListener('click', busy(go, async () => { await api('POST', 'admin/update/apply'); waitForRestart(u.latest.version); }));
        row.append(go);
      } else {
        parts.push(h('p', { class: 'muted' }, u.install === 'readonly' ? 'wren cannot write to the folder of its own binary, so replace it by hand.' : 'There is no build of this release for this platform yet.'));
      }
      if (u.latest.url) row.append(h('a', { class: 'btn', href: u.latest.url, target: '_blank', rel: 'noopener' }, 'Release notes'));
      parts.push(row);
    } else {
      parts.push(h('p', {}, 'wren ' + u.current + ' is the newest version' + (u.checked ? ', checked ' + new Date(u.checked * 1000).toLocaleString() : '') + '.'));
    }
    if (u.error) parts.push(h('p', { class: 'error' }, u.error));
    const check = h('button', { class: 'btn' }, icon('refresh'), 'Check now');
    check.addEventListener('click', busy(check, async () => { u = await api('POST', 'admin/update/check'); me.update = u.latest ? u.latest.version : null; draw(); }));
    const opt = (key, text) => h('label', { class: 'check' }, h('input', { type: 'checkbox', checked: u[key], onchange: async (e) => {
      const s = await loadAdminSettings(); s.updates = { check: u.check, auto: u.auto, [key]: e.target.checked }; await saveAdminSettings(); u[key] = e.target.checked;
    } }), text);
    parts.push(h('div', { class: 'row' }, check), opt('check', 'Look for new releases on GitHub every six hours and tell admins'),
      u.install === 'binary' ? opt('auto', 'Install new releases automatically') : null);
    put(box, ...parts);
  };
  draw();
  return box;
}

function waitForRestart(version) {
  toast('Installing wren ' + version + ', the panel reloads when it is back');
  const started = Date.now();
  const poll = async () => {
    try {
      const s = await fetch('/api/setup').then((r) => r.json());
      if (s.version === version) { location.reload(); return; }
    } catch { /* restarting */ }
    if (Date.now() - started < 180000) setTimeout(poll, 2000);
    else toast('wren did not come back with the new version, look at its log', true);
  };
  setTimeout(poll, 3000);
}

async function adminOverview() {
  const [o, upd] = await Promise.all([api('GET', 'admin/overview'), api('GET', 'admin/update').catch(() => null)]);
  const st = o.stats;
  const stat = (n, t) => h('div', { class: 'stat' }, h('b', {}, n), h('span', {}, t));
  page('Overview', 'wren ' + o.version + ' on ' + o.hostname + ', up for ' + fmtUptime(o.uptime) + '. Counters start at zero with each restart.',
    h('div', { class: 'stats' }, stat(st.received, 'messages received'), stat(st.delivered, 'stored in mailboxes'), stat(st.sent, 'sent out'),
      stat(st.bounced, 'bounced'), stat(st.spam, 'sorted as spam'), stat(st.rejected, 'rejected'), stat(o.queue.pending, 'waiting in queue'), stat(o.users, 'accounts')),
    upd ? updateSection(upd) : null,
    h('div', { class: 'section' }, h('h3', {}, 'Server'), h('table', {}, h('tbody', {},
      [['Storage', o.storage], ['Relay', o.relay], ['TLS', o.tls ? 'certificate loaded' : 'no certificate'], ['SMTP', o.listen.smtp.join(', ') || 'off'],
        ['Submission', o.listen.submission.join(', ') || 'off'], ['SMTPS', o.listen.implicit_tls.join(', ') || 'off'], ['Web', o.listen.web],
        ['Domains', o.domains.join(', ') || 'none'], ['Bayes filter', o.bayes.spam + ' spam / ' + o.bayes.ham + ' good mails learned']]
        .map(([k, v]) => h('tr', {}, h('td', { class: 'muted', style: 'width:180px' }, k), h('td', {}, String(v))))))),
    h('div', { class: 'section' }, h('h3', {}, 'Mailboxes'), o.mailboxes.length ? h('table', {}, h('tbody', {}, o.mailboxes.map((m) => h('tr', {}, h('td', {}, m.address), h('td', { class: 'muted' }, m.messages + ' messages'))))) : h('p', { class: 'muted' }, 'No mail yet.')));
}

async function adminUsers() {
  const [users, s, sentAs] = await Promise.all([api('GET', 'admin/users'), loadAdminSettings(), api('GET', 'admin/audit/send-as?limit=100').catch(() => [])]);
  const localPart = h('input', { placeholder: 'anna' });
  const domain = h('select', { style: 'width:auto' }, s.domains.map((d) => h('option', { value: d }, '@' + d)));
  const name = h('input', { placeholder: 'Anna Schmidt' });
  const role = h('input', { placeholder: 'Developer' });
  const isSystem = h('input', { type: 'checkbox' });
  const pw = h('input', { type: 'password', autocomplete: 'new-password' });
  const isAdmin = h('input', { type: 'checkbox' });
  const create = h('button', { class: 'btn primary' }, icon('plus'), 'Create account');
  create.addEventListener('click', busy(create, async () => {
    await api('POST', 'admin/users', { address: localPart.value.trim() + '@' + domain.value, name: name.value, title: role.value, password: pw.value, admin: isAdmin.checked, system: isSystem.checked });
    toast('Account created'); adminUsers();
  }));
  const act = (u, change, msg) => async () => { try { await api('PATCH', 'admin/users/' + encodeURIComponent(u.address), change); toast(msg); adminUsers(); } catch (e) { toast(e.message, true); } };
  page('Accounts', 'Everyone with a mailbox. Accounts log in to the web panel and to SMTP submission with their address and password.',
    h('div', { class: 'section tablewrap' }, h('table', {}, h('thead', {}, h('tr', {}, h('th', {}, 'Address'), h('th', {}, 'Name'), h('th', {}, 'Role'), h('th', {}, ''), h('th', {}, ''))),
      h('tbody', {}, users.map((u) => h('tr', {}, h('td', {}, u.address), h('td', {}, u.name), h('td', { class: 'muted' }, u.title),
        h('td', {}, u.admin ? h('span', { class: 'badge accent' }, 'admin') : null, ' ', u.system ? h('span', { class: 'badge', title: 'Sends without the domain signature' }, 'system') : null, ' ', u.disabled ? h('span', { class: 'badge warn' }, 'disabled') : null),
        h('td', { class: 'actions' },
          h('button', { class: 'btn small', onclick: act(u, { admin: !u.admin }, u.admin ? 'Admin rights removed' : 'Now an admin') }, u.admin ? 'Remove admin' : 'Make admin'), ' ',
          h('button', { class: 'btn small', title: 'Shown in the signature as {role}', onclick: () => { const t = prompt('Role of ' + u.address + ', e.g. Developer (empty removes it)', u.title || ''); if (t !== null) act(u, { title: t }, 'Role saved')(); } }, 'Role'), ' ',
          h('button', { class: 'btn small', title: 'System accounts (no-reply, newsletters) send without the domain signature', onclick: act(u, { system: !u.system }, u.system ? 'Normal account again' : 'Marked as system account') }, u.system ? 'Not system' : 'System'), ' ',
          h('button', { class: 'btn small', onclick: act(u, { disabled: !u.disabled }, u.disabled ? 'Enabled' : 'Disabled') }, u.disabled ? 'Enable' : 'Disable'), ' ',
          h('button', { class: 'btn small', onclick: () => { const p = prompt('New password for ' + u.address + ' (at least 8 characters)'); if (p) act(u, { password: p }, 'Password set')(); } }, 'Password'), ' ',
          h('button', { class: 'btn small danger', onclick: async () => { if (!confirm('Delete ' + u.address + '? Their mail stays stored.')) return; try { await api('DELETE', 'admin/users/' + encodeURIComponent(u.address)); adminUsers(); } catch (e) { toast(e.message, true); } } }, 'Delete'))))))),
    h('div', { class: 'section' }, h('h3', {}, 'New account'),
      s.domains.length ? [h('div', { class: 'grid2' },
        h('label', { class: 'field' }, h('span', {}, 'Address'), h('div', { class: 'row', style: 'flex-wrap:nowrap' }, h('div', { class: 'grow' }, localPart), domain)),
        h('label', { class: 'field' }, h('span', {}, 'Name'), name),
        h('label', { class: 'field' }, h('span', {}, 'Password'), pw),
        h('label', { class: 'field' }, h('span', {}, 'Role (optional)'), role),
        h('div', { class: 'row', style: 'align-self:end;margin-bottom:14px' }, h('label', { class: 'check', style: 'margin:0' }, isAdmin, 'Admin'),
          h('label', { class: 'check', style: 'margin:0', title: 'For no-reply and newsletter senders: no domain signature' }, isSystem, 'System account'))), create] : h('p', { class: 'muted' }, 'Add a domain first.')),
    h('div', { class: 'section tablewrap' }, h('h3', {}, 'Sent as another account'),
      h('p', {}, 'Every message an admin wrote in the name of another account from the webmail, newest first.'),
      sentAs.length ? h('table', {}, h('thead', {}, h('tr', {}, h('th', {}, 'When'), h('th', {}, 'Admin'), h('th', {}, 'As'), h('th', {}, 'Subject'), h('th', {}, 'Message-ID'))),
        h('tbody', {}, sentAs.map((e) => h('tr', {}, h('td', { class: 'muted' }, fmtFull(e.time)), h('td', {}, e.admin), h('td', {}, e.account), h('td', {}, e.subject || '(no subject)'),
          h('td', { class: 'mono muted' }, e.message_id))))) : h('p', { class: 'muted' }, 'Nothing yet.')));
}

async function adminDomains() {
  const s = await loadAdminSettings();
  const host = h('input', { value: s.hostname });
  const publicUrl = h('input', { value: s.public_url || '', placeholder: 'https://mail.example.com' });
  const domains = s.domains.slice();
  const save = h('button', { class: 'btn primary' }, 'Save');
  const dnsBox = h('div', {});
  const bimiLogo = h('input', { value: s.bimi_logo || '', placeholder: 'https://example.com/bimi/logo.svg' });
  const bimiCert = h('input', { value: s.bimi_certificate || '', placeholder: 'https://example.com/bimi/certificate.pem' });
  save.addEventListener('click', busy(save, async () => {
    Object.assign(adminSettings, { hostname: host.value.trim(), domains, public_url: publicUrl.value.trim(), bimi_logo: bimiLogo.value.trim(), bimi_certificate: bimiCert.value.trim() });
    await saveAdminSettings(); dnsInto(dnsBox); drawDkim();
  }));
  const dkimBox = h('div', {});
  const drawDkim = async () => {
    let list = [];
    try { list = await api('GET', 'admin/dkim'); } catch (e) { toast(e.message, true); }
    put(dkimBox, list.map((d) => h('div', { class: 'row', style: 'padding:8px 0;border-bottom:1px solid var(--line)' },
      h('b', { class: 'grow' }, d.domain),
      h('span', { class: 'badge ' + (d.enabled ? 'good' : '') }, d.enabled ? 'signing' : d.exists ? 'off' : 'no key'),
      d.exists
        ? h('button', { class: 'btn small', onclick: async () => { await api('PATCH', 'admin/dkim/' + encodeURIComponent(d.domain), { enabled: !d.enabled }); drawDkim(); dnsInto(dnsBox); } }, d.enabled ? 'Turn off' : 'Turn on')
        : h('button', { class: 'btn small primary', onclick: async (e) => { e.currentTarget.disabled = true; try { await api('POST', 'admin/dkim/' + encodeURIComponent(d.domain)); toast('Key created, add the new DNS record below'); } catch (er) { toast(er.message, true); } drawDkim(); dnsInto(dnsBox); } }, 'Create key'))));
  };
  drawDkim();
  page('Domains & DNS', 'The domains wren receives mail for, and the DNS records each one needs.',
    h('div', { class: 'section' },
      h('label', { class: 'field' }, h('span', {}, 'Host name of this server'), host, h('small', {}, 'Used in SMTP greetings and as the target of your MX records.')),
      h('div', { class: 'field' }, h('span', {}, 'Domains'), chipEditor(domains, 'example.com')),
      h('label', { class: 'field' }, h('span', {}, 'Public address of this panel (optional)'), publicUrl, h('small', {}, 'Over HTTPS, e.g. behind a reverse proxy. With it, other wren servers can show the profile pictures of your users.')), save),
    h('div', { class: 'section' }, h('h3', {}, 'Signing (DKIM)'),
      h('p', {}, 'Optional. Signs outgoing mail per domain so receivers can check it came from you, which keeps it out of spam folders. Create a key, then add the DNS record wren shows below.'), dkimBox),
    h('div', { class: 'section' }, h('h3', {}, 'Logo in Gmail and Apple Mail (BIMI)'),
      h('p', {}, 'Optional. Needs DKIM, DMARC set to quarantine or reject, an SVG Tiny PS logo and a mark certificate (VMC or CMC) from a certificate authority.'),
      h('div', { class: 'grid2' }, h('label', { class: 'field' }, h('span', {}, 'Logo URL'), bimiLogo), h('label', { class: 'field' }, h('span', {}, 'Certificate URL'), bimiCert)), h('button', { class: 'btn primary', onclick: () => save.click() }, 'Save')),
    h('div', { class: 'row', style: 'margin:22px 0 10px' }, h('h3', { style: 'margin:0' }, 'DNS records'), h('span', { class: 'grow' }), h('button', { class: 'btn small', onclick: () => dnsInto(dnsBox) }, icon('refresh'), 'Check again')),
    h('p', { class: 'muted', style: 'margin-top:0' }, 'Also ask your hosting provider to set the reverse DNS (PTR) of the server IP to ', h('code', { class: 'mono' }, s.hostname), '.'),
    dnsBox);
  dnsInto(dnsBox);
}

const SIG_PLACEHOLDERS = [['{name}', 'Name of the account'], ['{username}', 'Part before the @'], ['{email}', 'Full address'], ['{domain}', 'The domain'],
  ['{role}', 'Role, set under Accounts'], ['{banner}', 'The banner as an image'], ['{banner_url}', 'Address of the banner']];

let sigDomain = null;
async function adminSignature() {
  const [data, users] = await Promise.all([api('GET', 'admin/signatures'), api('GET', 'admin/users')]);
  if (!data.signatures.length) return page('Signature', null, h('p', { class: 'muted' }, 'Add a domain first.'));
  const cur = data.signatures.find((d) => d.domain === sigDomain) || data.signatures[0];
  sigDomain = cur.domain;
  const base = 'admin/signatures/' + encodeURIComponent(cur.domain);
  const domainSel = h('select', { style: 'width:auto', onchange: (e) => { sigDomain = e.target.value; adminSignature(); } },
    data.signatures.map((d) => h('option', { value: d.domain, selected: d.domain === cur.domain }, d.domain)));
  const enabled = h('input', { type: 'checkbox', checked: cur.enabled });
  const code = h('textarea', { class: 'mono sig-code', rows: 16, spellcheck: 'false' });
  code.value = cur.html;
  const width = h('input', { type: 'number', min: 50, max: 1200, value: cur.banner_width, style: 'width:110px' });
  const exclude = h('textarea', { class: 'mono', rows: 4, spellcheck: 'false', placeholder: 'no-reply@\n*-bot@\nnews@' + cur.domain });
  exclude.value = (cur.exclude || []).join('\n');
  const excludeList = () => exclude.value.split(/[\s,;]+/).filter(Boolean);
  const people = users.filter((u) => u.address.endsWith('@' + cur.domain));
  const who = h('select', {}, people.length ? people.map((u) => h('option', { value: u.address, selected: u.address === me.user.address },
    (u.name ? u.name + ' · ' : '') + u.address + (u.system ? ' (system)' : ''))) : h('option', { value: '' }, 'Example person'));
  // Same origin so the banner loads; scripts stay off without allow-scripts.
  const frame = h('iframe', { class: 'sig-frame', sandbox: 'allow-same-origin', title: 'Preview' });
  const textOut = h('pre', { class: 'mono' });
  const previewNote = h('p', { class: 'muted', style: 'margin:8px 0 0' });
  const preview = debounce(async () => {
    try {
      const r = await api('POST', base + '/preview', { html: code.value, address: who.value || undefined, banner_width: +width.value || undefined, exclude: excludeList() });
      frame.srcdoc = '<!doctype html><html><head><meta charset="utf-8"><style>body{margin:18px;font:14px/1.5 Arial,Helvetica,sans-serif;color:#1c1c1c;background:#fff}</style></head><body>' +
        '<p>Hi Anna,</p><p>thanks for the quick answer, see you on the server.</p>' + r.html + '</body></html>';
      textOut.textContent = r.text;
      previewNote.textContent = r.skip === 'excluded' ? r.address + ' is on the exclusion list, its mail goes out without the signature.'
        : r.skip ? r.address + ' is a system account, its mail goes out without the signature.' : '';
    } catch (e) { textOut.textContent = e.message; }
  }, 250);
  code.addEventListener('input', preview);
  width.addEventListener('input', preview);
  exclude.addEventListener('input', preview);
  who.addEventListener('change', preview);
  const insert = (p) => { const s = code.selectionStart, e = code.selectionEnd; code.setRangeText(p, s, e, 'end'); code.focus(); preview(); };
  const save = h('button', { class: 'btn primary' }, 'Save');
  save.addEventListener('click', busy(save, async () => {
    await api('PUT', base, { enabled: enabled.checked, html: code.value, banner_width: +width.value || undefined, exclude: excludeList() });
    toast(enabled.checked ? 'Saved, new mail from ' + cur.domain + ' gets this signature' : 'Saved, the signature is off');
    adminSignature();
  }));
  const pick = h('input', { type: 'file', accept: 'image/png,image/jpeg,image/gif', class: 'hide' });
  pick.addEventListener('change', () => {
    const f = pick.files[0];
    if (!f) return;
    const reader = new FileReader();
    reader.onload = async () => {
      try {
        await api('PUT', base + '/banner', { content_type: f.type, data: String(reader.result).split(',')[1] || '' });
        toast('Banner uploaded');
        adminSignature();
      } catch (e) { toast(e.message, true); }
    };
    reader.readAsDataURL(f);
  });
  const bannerBox = h('div', { class: 'row', style: 'gap:14px;align-items:center' },
    cur.banner ? h('img', { src: cur.banner, alt: 'Banner', class: 'sig-banner' }) : h('span', { class: 'muted' }, 'No banner yet.'),
    h('div', { class: 'row' }, h('button', { class: 'btn', onclick: () => pick.click() }, icon('image'), cur.banner ? 'Replace' : 'Upload banner'),
      cur.banner ? h('button', { class: 'btn danger', onclick: async () => { await api('DELETE', base + '/banner'); adminSignature(); } }, 'Remove') : null), pick);
  page('Signature', 'One signature for everyone on a domain. wren adds it when the mail leaves, so it also shows up in mail sent from Outlook, Thunderbird or a phone.',
    h('div', { class: 'section' },
      h('div', { class: 'row', style: 'margin-bottom:12px' }, h('label', { class: 'field', style: 'margin:0' }, h('span', {}, 'Domain'), domainSel),
        h('label', { class: 'check', style: 'align-self:end;margin:0 0 10px 14px' }, enabled, 'Add to outgoing mail')),
      h('label', { class: 'field' }, h('span', {}, 'Never add it for'), exclude,
        h('small', {}, 'One per line: a full address (news@' + cur.domain + '), a local part for any address of this domain (no-reply@) or a pattern with * (*-bot@). A +tag does not matter, no-reply@ also covers no-reply+reset@. Saved with the signature.')),
      h('div', { class: 'note' }, h('div', { class: 'grow' }, 'Added to new mail and replies that accounts of this domain write in the webmail or send over SMTP (ports 587 and 465). Left out for the addresses listed above, for system accounts (mark them under Accounts; no-reply@, noreply@, notifications@ and similar count automatically, also with _ or . instead of -), automatic replies, list and bulk mail, and replies that already contain it. The From address decides, not the login. Signed or encrypted mail stays untouched. The plain text version is made from the HTML.'))),
    h('div', { class: 'section' }, h('h3', {}, 'Banner'),
      h('p', {}, 'PNG, JPEG or GIF up to 512 KB. Upload it twice as wide as it is shown so it stays sharp on phones. Recipients load it from your own server' +
        (cur.banner_url ? ':' : ', at the public address under Domains & DNS (or https://host name).'), cur.banner_url ? [' ', h('code', { class: 'mono' }, cur.banner_url)] : null),
      bannerBox,
      h('label', { class: 'field', style: 'margin-top:12px' }, h('span', {}, 'Shown width in pixels'), width)),
    h('div', { class: 'section sig-layout' },
      h('div', {}, h('h3', {}, 'HTML'),
        h('div', { class: 'row', style: 'gap:6px;margin-bottom:8px' }, SIG_PLACEHOLDERS.map(([p, t]) => h('button', { class: 'btn small', type: 'button', title: t, onclick: () => insert(p) }, p))),
        code,
        h('div', { class: 'row', style: 'margin-top:10px' }, save,
          h('button', { class: 'btn', type: 'button', onclick: () => { if (confirm('Replace the HTML with the default design?')) { code.value = data.default_html; preview(); } } }, 'Default design'))),
      h('div', {}, h('div', { class: 'row', style: 'margin-bottom:8px' }, h('h3', { class: 'grow', style: 'margin:0' }, 'Preview'), who),
        frame, previewNote, h('h3', { style: 'margin-top:14px' }, 'Plain text'), textOut)));
  preview();
}

async function adminDelivery() {
  const s = await loadAdminSettings();
  const r = s.relay;
  const modes = [['direct', 'Direct', 'wren looks up the MX of each recipient and delivers itself. Needs port 25 outbound.'],
    ['smarthost', 'Smarthost', 'Hand outgoing mail to a provider such as Mailgun, SES or your ISP.'], ['off', 'Off', 'Only receive mail, never send to other servers.']];
  const desc = h('p', { class: 'muted' });
  const hostBox = h('div', {});
  const seg = h('div', { class: 'segmented' });
  const drawMode = () => {
    put(seg, ...modes.map(([v, t]) => h('button', { class: r.mode === v ? 'on' : '', onclick: () => { r.mode = v; drawMode(); } }, t)));
    desc.textContent = modes.find((m) => m[0] === r.mode)[2];
    hostBox.classList.toggle('hide', r.mode !== 'smarthost');
  };
  const bind = (obj, key, attrs) => h('input', Object.assign({ value: obj[key] == null ? '' : obj[key], oninput: (e) => { obj[key] = attrs && attrs.type === 'number' ? Number(e.target.value) : e.target.value; } }, attrs || {}));
  hostBox.append(h('div', { class: 'grid2' },
    h('label', { class: 'field' }, h('span', {}, 'Host'), bind(r, 'host', { placeholder: 'smtp.mailgun.org' })),
    h('label', { class: 'field' }, h('span', {}, 'Port'), bind(r, 'port', { type: 'number', placeholder: '587' })),
    h('label', { class: 'field' }, h('span', {}, 'User name'), bind(r, 'username', { autocomplete: 'off' })),
    h('label', { class: 'field' }, h('span', {}, 'Password'), bind(r, 'password', { type: 'password', autocomplete: 'new-password' })),
    h('label', { class: 'field' }, h('span', {}, 'Encryption'), h('select', { onchange: (e) => { r.tls = e.target.value; } },
      [['auto', 'Automatic (465 = TLS, else STARTTLS)'], ['starttls', 'STARTTLS'], ['implicit', 'TLS'], ['none', 'None']].map(([v, t]) => h('option', { value: v, selected: r.tls === v }, t))))));
  drawMode();

  const aliases = Object.entries(s.aliases || {}).map(([k, v]) => ({ k, v }));
  const aliasBox = h('div', {});
  const drawAliases = () => put(aliasBox, ...aliases.map((a, i) => h('div', { class: 'row', style: 'margin-bottom:8px' },
    h('div', { class: 'grow' }, h('input', { value: a.k, placeholder: 'info@example.com or @example.com', oninput: (e) => { a.k = e.target.value; } })),
    h('span', { class: 'muted' }, '→'),
    h('div', { class: 'grow' }, h('input', { value: a.v, placeholder: 'anna@example.com, ben@gmail.com', oninput: (e) => { a.v = e.target.value; } })),
    h('button', { class: 'btn small icon ghost', onclick: () => { aliases.splice(i, 1); drawAliases(); } }, icon('x')))),
    h('button', { class: 'btn small', onclick: () => { aliases.push({ k: '', v: '' }); drawAliases(); } }, icon('plus'), 'Add alias'));
  drawAliases();
  const catchAll = h('input', { value: s.catch_all || '', placeholder: 'anna@example.com' });
  const save = h('button', { class: 'btn primary' }, 'Save');
  save.addEventListener('click', busy(save, async () => {
    adminSettings.aliases = Object.fromEntries(aliases.filter((a) => a.k.trim() && a.v.trim()).map((a) => [a.k.trim(), a.v.trim()]));
    adminSettings.catch_all = catchAll.value.trim() || null;
    await saveAdminSettings();
  }));
  page('Delivery', 'How mail leaves this server, and where incoming mail for addresses without an account goes.',
    h('div', { class: 'section' }, h('h3', {}, 'Outgoing mail'), seg, desc, hostBox),
    h('div', { class: 'section' }, h('h3', {}, 'Aliases'), h('p', {}, 'Forward an address to one or more mailboxes, local or elsewhere. @example.com catches the rest of a domain.'), aliasBox,
      h('label', { class: 'field', style: 'margin-top:14px' }, h('span', {}, 'Catch-all for every domain'), catchAll)),
    h('div', { class: 'section' }, h('h3', {}, 'Limits'), h('div', { class: 'grid2' },
      h('label', { class: 'field' }, h('span', {}, 'Largest message (MB)'), bind(s, 'max_message_mb', { type: 'number', min: 1 })),
      h('label', { class: 'field' }, h('span', {}, 'Recipients per message'), bind(s, 'max_recipients', { type: 'number', min: 1 })))),
    save);
}

async function adminSpam() {
  const [s, o] = await Promise.all([loadAdminSettings(), api('GET', 'admin/overview')]);
  const sp = s.spam;
  const num = (key, step) => h('input', { type: 'number', step, value: sp[key], oninput: (e) => { sp[key] = Number(e.target.value); } });
  const chk = (key, text) => h('label', { class: 'check' }, h('input', { type: 'checkbox', checked: sp[key], onchange: (e) => { sp[key] = e.target.checked; } }), text);
  const lists = sp.dnsbl.slice();
  const save = h('button', { class: 'btn primary' }, 'Save');
  save.addEventListener('click', busy(save, async () => { sp.dnsbl = lists; await saveAdminSettings(); }));
  page('Spam filter', 'Every incoming message gets a score. At the threshold it lands in Spam; above the reject score wren refuses it during the SMTP dialogue.',
    h('div', { class: 'section' }, chk('enabled', 'Filter incoming mail'), chk('check_spf', 'Check SPF of the sending server'), chk('bayes', 'Learn from Spam and Not spam clicks (Bayes)'),
      h('p', { class: 'muted' }, 'The Bayes filter has learned ' + o.bayes.spam + ' spam and ' + o.bayes.ham + ' good messages. It starts scoring after ten of each.')),
    h('div', { class: 'section' }, h('h3', {}, 'Scores'), h('div', { class: 'grid2' },
      h('label', { class: 'field' }, h('span', {}, 'Move to Spam at'), num('threshold', 0.5), h('small', {}, 'Default 5')),
      h('label', { class: 'field' }, h('span', {}, 'Reject at'), num('reject_above', 0.5), h('small', {}, '0 keeps everything')))),
    h('div', { class: 'section' }, h('h3', {}, 'DNS blocklists'), h('p', {}, 'Optional. Some lists refuse queries from public resolvers, so set your own DNS server in wren.toml if you use them.'),
      chipEditor(lists, 'zen.spamhaus.org')),
    h('div', { class: 'section' }, h('h3', {}, 'Attachments'),
      h('p', {}, 'wren looks inside zip and gzip files without unpacking them and marks zip bombs. With a VirusTotal API key it also looks up every attachment there. Only the SHA-256 hash is sent, never the file, so files nobody has uploaded before come back as unknown. A free key allows four lookups a minute; when the limit is reached wren lets the mail through unchecked.'),
      h('label', { class: 'field' }, h('span', {}, 'VirusTotal API key'),
        h('input', { type: 'password', autocomplete: 'off', placeholder: 'Leave empty to switch the lookup off', value: s.security.virustotal_key || '', oninput: (e) => { s.security.virustotal_key = e.target.value.trim(); } }),
        h('small', {}, 'Free at virustotal.com, under your profile > API key.'))),
    save);
}

async function adminWebhooks() {
  const s = await loadAdminSettings();
  const events = ['message.received', 'message.sent', 'message.bounced', 'spam.detected', 'update.available'];
  const box = h('div', {});
  const randomSecret = () => Array.from(crypto.getRandomValues(new Uint8Array(20)), (b) => b.toString(16).padStart(2, '0')).join('');
  const draw = () => put(box, ...s.webhooks.map((w, i) => h('div', { class: 'section' },
    h('div', { class: 'row' }, h('label', { class: 'check', style: 'margin:0' }, h('input', { type: 'checkbox', checked: w.enabled, onchange: (e) => { w.enabled = e.target.checked; } }), 'Active'), h('span', { class: 'grow' }),
      w.id ? h('button', { class: 'btn small', onclick: async (e) => { const b = e.currentTarget; b.disabled = true; try { const r = await api('POST', 'admin/webhooks/test', { id: w.id }); toast('Answered ' + r.status, r.status >= 300); } catch (er) { toast(er.message, true); } finally { b.disabled = false; } } }, 'Send test') : null,
      h('button', { class: 'btn small danger', onclick: () => { s.webhooks.splice(i, 1); draw(); } }, 'Remove')),
    h('label', { class: 'field', style: 'margin-top:12px' }, h('span', {}, 'URL'), h('input', { value: w.url, placeholder: 'https://example.com/hooks/mail', oninput: (e) => { w.url = e.target.value; } })),
    h('div', { class: 'field' }, h('span', {}, 'Events (none ticked means all)'), h('div', { class: 'row' }, events.map((ev) => h('label', { class: 'check', style: 'margin:0 12px 0 0' },
      h('input', { type: 'checkbox', checked: (w.events || []).includes(ev), onchange: (e) => { w.events = (w.events || []).filter((x) => x !== ev); if (e.target.checked) w.events.push(ev); } }), h('span', { class: 'mono' }, ev))))),
    h('label', { class: 'field' }, h('span', {}, 'Secret for the X-Wren-Signature header (HMAC-SHA256)'), h('div', { class: 'row' }, h('div', { class: 'grow' }, h('input', { class: 'mono', value: w.secret, oninput: (e) => { w.secret = e.target.value; } })),
      h('button', { class: 'btn small', onclick: () => { w.secret = randomSecret(); draw(); } }, 'Generate'))))),
    h('button', { class: 'btn', onclick: () => { s.webhooks.push({ id: '', url: '', events: [], secret: randomSecret(), enabled: true }); draw(); } }, icon('plus'), 'Add webhook'));
  draw();
  const save = h('button', { class: 'btn primary', style: 'margin-top:16px' }, 'Save');
  save.addEventListener('click', busy(save, async () => { await saveAdminSettings(); adminWebhooks(); }));
  page('Webhooks', 'wren POSTs JSON to these URLs when something happens: { "event", "time", "data" }.', box, save);
}

async function adminQueue() {
  const items = await api('GET', 'admin/queue');
  page('Queue', 'Outgoing mail that has not been delivered yet, and mail that failed for good. wren retries for 48 hours.',
    h('div', { class: 'row', style: 'margin-bottom:12px' }, h('span', { class: 'grow' }), h('button', { class: 'btn small', onclick: adminQueue }, icon('refresh'), 'Refresh')),
    items.length ? h('div', { class: 'section tablewrap' }, h('table', {}, h('thead', {}, h('tr', {}, h('th', {}, 'Message'), h('th', {}, 'To'), h('th', {}, 'Tries'), h('th', {}, 'Status'), h('th', {}, ''))),
      h('tbody', {}, items.map((it) => h('tr', {},
        h('td', {}, h('div', {}, h('b', {}, it.subject || '(no subject)')), h('div', { class: 'muted', style: 'font-size:12px' }, 'from ' + (it.from || '<>') + ' · ' + fmtFull(it.created))),
        h('td', {}, it.rcpts.join(', ')),
        h('td', {}, it.attempts),
        h('td', { style: 'max-width:320px' }, h('span', { class: 'badge ' + (it.state === 'failed' ? 'warn' : 'accent') }, it.state), ' ',
          it.state === 'pending' && it.next_attempt ? h('span', { class: 'muted', style: 'font-size:12px' }, 'next try ' + fmtTime(it.next_attempt)) : null,
          it.last_error ? h('div', { class: 'muted', style: 'font-size:12px;overflow-wrap:anywhere' }, it.last_error) : null),
        h('td', { class: 'actions' },
          h('button', { class: 'btn small', onclick: async () => { await api('POST', 'admin/queue/' + it.id + '/retry'); toast('Retrying'); setTimeout(adminQueue, 1500); } }, 'Retry'), ' ',
          h('button', { class: 'btn small danger', onclick: async () => { if (!confirm('Drop this message?')) return; await api('DELETE', 'admin/queue/' + it.id); adminQueue(); } }, 'Drop')))))))
      : h('div', { class: 'section empty' }, bird('fly'), 'The queue is empty.'));
}

// ---------- boot ----------

document.addEventListener('keydown', (e) => {
  if (e.key === 'Escape' && !document.querySelector('.overlay')) { if (menuEl) { closeMenu(); return; } if (view.sel.size) { clearSel(); return; } }
  if (!me || (e.target.closest && e.target.closest('input, textarea, select')) || e.ctrlKey || e.metaKey || e.altKey) return;
  if (e.key === 'c' && me.user.address && !document.querySelector('.overlay')) { e.preventDefault(); compose(); }
  if (e.key === '/' && searchInput) { e.preventDefault(); searchInput.focus(); }
});
window.addEventListener('hashchange', route);
// The server holds /api/mailbox/wait open until something arrives, so new mail shows up at once.
let liveRun = 0;
async function live() {
  const run = ++liveRun;
  const box = view.mailbox;
  let version = null;
  while (run === liveRun && me && me.user.address) {
    try {
      const q = new URLSearchParams();
      if (box) q.set('mailbox', box);
      if (version != null) q.set('since', version);
      const r = await api('GET', 'mailbox/wait?' + q);
      if (run !== liveRun) return;
      if (version != null && r.version !== version) {
        refreshCounts();
        if (mailEl && main.contains(mailEl) && !view.q && view.offset <= 50) loadList(true);
      }
      version = r.version;
    } catch {
      await new Promise((res) => setTimeout(res, 4000));
    }
  }
}

async function boot() {
  applyTheme();
  if (location.hash.startsWith('#/go?')) return renderGo();
  if (!token) {
    try {
      const s = await api('GET', 'setup');
      return s.needs_setup ? renderSetup(s) : renderLogin();
    } catch (e) {
      put(root, h('div', { class: 'auth' }, h('div', { class: 'card' }, h('div', { class: 'error' }, 'wren is not reachable: ' + e.message))));
      return;
    }
  }
  try { me = await api('GET', 'me'); } catch { token = null; local.set('wren.token', null); return boot(); }
  if (me.user.address) me.accounts = await api('GET', 'me/accounts').catch(() => []);
  if (me.user.address) me.shared = await api('GET', 'shared').catch(() => []);
  mailEl = null;
  renderShell();
  route();
  live();
}

boot();
