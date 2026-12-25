// Page d'une division : survoler une équipe (arbre, classements, calendrier) met ses matchs en évidence et les résume
// en bas de l'écran. Un clic sur une ligne de classement garde l'équipe affichée ; un second clic ou Échap l'enlève.
const MATCH = '.bracket-match, .match-row';
const recap = document.body.appendChild(document.createElement('div'));
recap.className = 'team-recap';
// Doublon visuel de la page : inutile aux lecteurs d'écran.
recap.setAttribute('aria-hidden', 'true');
recap.hidden = true;

let shown = null;
let pinned = null;

/** Équipe sous le pointeur. Dans l'arbre, le lien du match couvre toute la boîte : on cherche la ligne à cette hauteur. */
function teamAt(target, y) {
  const direct = target.closest('[data-team]');
  if (direct) return direct.dataset.team;
  const rows = target.closest('.bracket-match')?.querySelectorAll('[data-team]') ?? [];
  return [...rows].find((e) => y >= e.getBoundingClientRect().top && y < e.getBoundingClientRect().bottom)?.dataset.team;
}

/** Adversaire et score d'un match, vus par `team`. */
function result(match, team) {
  const bracket = match.matches('.bracket-match');
  const sides = [...match.querySelectorAll(bracket ? '.bracket-team' : '[data-team]')];
  const scores = bracket
    ? sides.map((s) => parseInt(s.querySelector('strong')?.textContent, 10))
    : match.querySelector('.match-score-plate').textContent.split('–').map((s) => parseInt(s, 10));
  const us = sides.findIndex((s) => s.dataset.team === team);
  const [won, lost] = [scores[us], scores[1 - us]];
  const played = won >= 0 && lost >= 0;
  const name = sides[1 - us].querySelector('.bracket-name') ?? sides[1 - us];
  return {
    opponent: name.matches('.bracket-team') ? 'À déterminer' : name.textContent.trim(),
    score: played ? `${won} – ${lost}` : 'à venir',
    outcome: !played ? 'next' : won > lost ? 'win' : won < lost ? 'loss' : 'draw',
  };
}

function group(title, matches, team) {
  if (!matches.length) return [];
  const results = matches.map((m) => result(m, team));
  const count = (o) => results.filter((r) => r.outcome === o).length;
  const head = document.createElement('p');
  head.textContent = `${title} : ${count('win')} V, ${count('loss')} D`;
  const list = document.createElement('ul');
  for (const r of results) {
    const item = list.appendChild(document.createElement('li'));
    item.className = `is-${r.outcome}`;
    item.append(Object.assign(document.createElement('strong'), { textContent: r.score }), ` ${r.opponent}`);
  }
  return [head, list];
}

function show(team) {
  if (team === shown) return;
  shown = team;
  document.querySelectorAll('.is-team, .has-team').forEach((e) => e.classList.remove('is-team', 'has-team'));
  document.body.classList.toggle('team-focus', team !== null);
  recap.hidden = team === null;
  if (team === null) return;
  const mine = [...document.querySelectorAll('[data-team]')].filter((e) => e.dataset.team === team);
  mine.forEach((e) => e.classList.add('is-team'));
  const matches = mine.map((e) => e.closest(MATCH)).filter(Boolean);
  matches.forEach((m) => m.classList.add('has-team'));
  const title = document.createElement('strong');
  title.className = 'team-recap-name';
  title.textContent = document.querySelector(`tr[data-team="${team}"] .name`)?.textContent ?? '';
  // Ordre chronologique : la colonne de l'arbre donne le tour.
  const playoffs = matches.filter((m) => m.matches('.bracket-match')).sort((a, b) => parseFloat(a.style.left) - parseFloat(b.style.left));
  recap.replaceChildren(
    title,
    ...group('Phase régulière', matches.filter((m) => m.matches('.match-row')), team),
    ...group(document.querySelector('.bracket')?.dataset.group, playoffs, team),
  );
}

document.addEventListener('pointermove', (e) => {
  if (e.pointerType === 'mouse') show(teamAt(e.target, e.clientY) ?? pinned);
});
document.documentElement.addEventListener('pointerleave', () => show(pinned));
document.addEventListener('focusin', (e) => {
  if (e.target.matches(':focus-visible')) show(e.target.closest('[data-team]')?.dataset.team ?? pinned);
});
document.addEventListener('click', (e) => {
  const row = e.target.closest('tr[data-team]');
  if (!row || e.target.closest('a')) return;
  pinned = pinned === row.dataset.team ? null : row.dataset.team;
  show(pinned);
});
document.addEventListener('keydown', (e) => {
  if (e.key === 'Escape') show((pinned = null));
});
