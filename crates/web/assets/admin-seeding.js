// Écran de seeding (#224) : déplace sur place ce que les boutons du formulaire feraient sur le serveur (flèches),
// ajoute le glisser-déposer des équipes et des limites, le détail sans défilement et l'alerte avant de quitter.
// L'ordre du DOM est l'ordre affiché et l'ordre envoyé. Mêmes règles que `Liste` dans admin_seeding.rs.
const form = document.getElementById('seeding-form');
const list = document.getElementById('liste');
const detail = document.getElementById('detail');

if (detail) {
  // ---------- Détail d'une équipe ----------
  detail.classList.add('is-scripted');
  const select = (id, focus) => {
    detail.querySelectorAll('section').forEach((s) => s.classList.toggle('is-open', s.id === `detail-${id}`));
    list.querySelectorAll('.seeding-row').forEach((r) => r.classList.toggle('is-selected', r.dataset.id === id));
    detail.scrollTop = 0;
    if (focus) document.getElementById(`detail-${id}`)?.focus({ preventScroll: true });
  };
  list.addEventListener('click', (e) => {
    const row = e.target.closest('.seeding-row');
    if (!row || e.target.closest('button, .seeding-grip, .seeding-late')) return;
    const link = e.target.closest('a');
    if (link && (e.ctrlKey || e.metaKey || e.shiftKey)) return;
    e.preventDefault();
    select(row.dataset.id, link && e.detail === 0); // detail 0 : touche Entrée
  });
  detail.addEventListener('click', (e) => {
    const close = e.target.closest('.seeding-close');
    if (!close) return;
    e.preventDefault();
    select(null);
    document.getElementById(close.hash.slice(1)).querySelector('a').focus();
  });
  if (location.hash.startsWith('#detail-')) select(location.hash.slice(8));

  if (form) edit(select);
}

function edit(select) {
  form.classList.add('seeding-on');
  document.querySelector('.seeding-help')?.classList.add('seeding-on');
  const limits = [...list.querySelectorAll('[data-limite]')];
  const reste = list.querySelector('[data-reste]');
  const live = document.getElementById('seeding-live');
  const count = (n) => `${n} équipe${n > 1 ? 's' : ''}`;

  // ---------- État : { order, sizes, rest }, des lignes ----------
  const read = () => {
    const s = { order: [], sizes: [], rest: [] };
    let inRest = false;
    for (const li of list.children) {
      if (li === reste) inRest = true;
      else if (li.dataset.limite) s.sizes.push(0);
      else if (inRest) s.rest.push(li);
      else { s.order.push(li); s.sizes[s.sizes.length - 1] += 1; }
    }
    return s;
  };

  // Une division au calendrier généré garde ses équipes.
  const slice = (s, k) => s.order.slice(s.sizes.slice(0, k).reduce((a, b) => a + b, 0)).slice(0, s.sizes[k]);
  const locked = limits.flatMap((l, k) => ('calendrier' in l.dataset ? [[k, new Set(slice(read(), k))]] : []));
  const allowed = (s) => locked.every(([k, teams]) => s.sizes[k] === teams.size && slice(s, k).every((t) => teams.has(t)));

  // `pivot` reste en place dans le DOM : il garde le focus et le pointeur capturé.
  const write = (s, pivot) => {
    if (!allowed(s)) return;
    const nodes = [];
    let start = 0;
    s.sizes.forEach((n, k) => {
      nodes.push(limits[k], ...s.order.slice(start, start + n));
      start += n;
      limits[k].querySelector('.seeding-count').textContent = count(n);
    });
    nodes.push(reste, ...s.rest);
    if (nodes.every((n, i) => n === list.children[i])) return;
    const p = nodes.indexOf(pivot);
    pivot.before(...nodes.slice(0, p));
    pivot.after(...nodes.slice(p + 1));
    s.order.forEach((li, i) => { li.querySelector('.seeding-num').textContent = i + 1; });
    s.rest.forEach((li) => { li.querySelector('.seeding-num').textContent = '–'; });
    reste.querySelector('.seeding-count').textContent = count(s.rest.length);
    form.querySelectorAll('[aria-pressed]').forEach((b) => b.setAttribute('aria-pressed', 'false'));
    setDirty();
  };

  const divisionOf = (s, index) => {
    let end = 0;
    return s.sizes.findIndex((n) => (end += n) > index);
  };
  const resize = (s, k, by) => ({ ...s, sizes: s.sizes.map((n, i) => (i === k ? n + by : n)) });
  const swap = (s, i, j) => {
    const order = [...s.order];
    [order[i], order[j]] = [order[j], order[i]];
    return { ...s, order };
  };
  // Limite `k` placée après `cut` équipes ; aucune des deux divisions voisines ne se vide, une division déjà vide peut
  // le rester. La division 1 n'a pas de limite.
  const setLimit = (s, k, cut) => {
    if (!k) return s;
    const before = s.sizes.slice(0, k - 1).reduce((a, b) => a + b, 0);
    const total = s.sizes[k - 1] + s.sizes[k];
    const n = Math.max(Math.min(1, s.sizes[k - 1]), Math.min(total - Math.min(1, s.sizes[k]), cut - before));
    return resize(resize(s, k - 1, n - s.sizes[k - 1]), k, total - n - s.sizes[k]);
  };

  // ---------- Flèches ----------
  const step = (s, li, up) => {
    const k = Number(li.dataset.limite);
    if (li.dataset.limite) return setLimit(s, k, s.sizes.slice(0, k).reduce((a, b) => a + b, 0) + (up ? -1 : 1));
    const i = s.order.indexOf(li);
    if (i >= 0) return s.order[i + (up ? -1 : 1)] ? swap(s, i, i + (up ? -1 : 1)) : s;
    if (!up) return s;
    return { ...resize(s, s.sizes.length - 1, 1), order: [...s.order, li], rest: s.rest.filter((r) => r !== li) };
  };
  const announce = (li) => {
    const s = read();
    const k = Number(li.dataset.limite);
    const say = (d) => `${limits[d].dataset.title}, ${count(s.sizes[d])}`;
    if (k) { live.textContent = `${say(k - 1)} ; ${say(k)}`; return; }
    const i = s.order.indexOf(li);
    const name = li.querySelector('a').textContent;
    live.textContent = i < 0 ? `${name} : à placer` : `${name} : place ${i + 1}, ${limits[divisionOf(s, i)].dataset.title}`;
  };
  list.addEventListener('click', (e) => {
    const button = e.target.closest('button[name="op"]');
    const op = button && /^(haut|bas):/.exec(button.value)?.[1];
    if (!op) return;
    e.preventDefault();
    const li = button.closest('li');
    write(step(read(), li, op === 'haut'), li);
    li.scrollIntoView({ block: 'nearest' });
    announce(li);
  });

  // ---------- Glisser-déposer (souris, doigt, stylet) ----------
  const middle = (el) => {
    const r = el.getBoundingClientRect();
    return r.top + r.height / 2;
  };
  // Tout se calcule depuis l'état au début du geste : le résultat ne dépend pas du trajet.
  const drop = (start, li, y) => {
    const above = (el) => middle(el) < y;
    if (li.dataset.limite) return setLimit(start, Number(li.dataset.limite), start.order.filter(above).length);
    const from = start.order.indexOf(li);
    const order = start.order.filter((t) => t !== li);
    const rest = start.rest.filter((t) => t !== li);
    if (above(reste)) {
      rest.splice(rest.filter(above).length, 0, li);
      const s = { ...start, order, rest };
      return from < 0 ? s : resize(s, divisionOf(start, from), -1);
    }
    order.splice(order.filter(above).length, 0, li);
    const s = { ...start, order, rest };
    return from < 0 ? resize(s, Math.max(0, limits.findLastIndex(above)), 1) : s;
  };
  list.addEventListener('pointerdown', (e) => {
    const grip = e.target.closest('.seeding-grip');
    if (!grip || e.button) return;
    e.preventDefault();
    const li = grip.closest('li');
    const start = read();
    let y = e.clientY;
    let frame;
    const move = () => write(drop(start, li, y), li);
    // Défilement quand le pointeur approche du haut ou du bas de l'écran.
    const scroll = () => {
      const by = y < 110 ? -10 : y > innerHeight - 90 ? 10 : 0;
      if (by) { scrollBy(0, by); move(); }
      frame = requestAnimationFrame(scroll);
    };
    const end = (cancelled) => {
      cancelAnimationFrame(frame);
      grip.onpointermove = grip.onpointerup = grip.onpointercancel = null;
      if (cancelled) write(start, li);
      // Une fois le dernier déplacement affiché : sinon l'ancrage du défilement, rétabli, ferait sauter la page.
      requestAnimationFrame(() => requestAnimationFrame(() => li.classList.remove('is-dragged')));
      announce(li);
    };
    grip.setPointerCapture(e.pointerId);
    li.classList.add('is-dragged');
    if (li.dataset.id) select(li.dataset.id);
    frame = requestAnimationFrame(scroll);
    grip.onpointermove = (m) => { y = m.clientY; move(); };
    grip.onpointerup = () => end(false);
    grip.onpointercancel = () => end(true);
  });

  // ---------- Modifications non enregistrées ----------
  let dirty = form.hasAttribute('data-modified');
  const setDirty = () => {
    dirty = true;
    document.getElementById('seeding-dirty').hidden = false;
  };
  form.addEventListener('submit', () => { dirty = false; });
  addEventListener('beforeunload', (e) => { if (dirty) e.preventDefault(); });
}
