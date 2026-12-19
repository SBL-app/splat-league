// Écran de placement (#25) : glisser-déposer natif (HTML5) par-dessus les <select>, qui restent la seule source du
// formulaire, et panneau de détail chargé sans recharger la page (le placement en cours n'est pas perdu).
// Sans JavaScript, tout fonctionne avec les listes déroulantes et les liens « Détail ».
const columnOf = (division) => document.querySelector(`.placement-column ul[data-division="${division}"]`);

document.querySelectorAll('.placement-team[draggable="true"]').forEach((li) => {
  li.addEventListener('dragstart', (e) => e.dataTransfer.setData('text/plain', li.id));
  li.querySelector('select').addEventListener('change', (e) => columnOf(e.target.value)?.append(li));
});

document.querySelectorAll('.placement-column ul[data-division]').forEach((ul) => {
  ul.addEventListener('dragover', (e) => { e.preventDefault(); ul.classList.add('placement-drop'); });
  ul.addEventListener('dragleave', () => ul.classList.remove('placement-drop'));
  ul.addEventListener('drop', (e) => {
    e.preventDefault();
    ul.classList.remove('placement-drop');
    const li = document.getElementById(e.dataTransfer.getData('text/plain'));
    const select = li?.querySelector('select');
    if (!select) return;
    select.value = ul.dataset.division;
    ul.append(li);
  });
});

document.addEventListener('click', async (e) => {
  const link = e.target.closest('a[data-detail]');
  if (!link) return;
  e.preventDefault();
  const html = await (await fetch(link.href)).text();
  const panel = new DOMParser().parseFromString(html, 'text/html').getElementById('detail');
  if (!panel) return;
  document.getElementById('detail').replaceWith(panel);
  panel.focus();
});
