// For looking at the drawn screens only: shows the state named after the #.
const states = [...document.querySelectorAll('[data-state]')];
const names = [...new Set(states.flatMap(e => e.dataset.state.split(' ')))];
const strip = document.querySelector('.preview');
function show() {
  const now = names.includes(location.hash.slice(1)) ? location.hash.slice(1) : names[0];
  for (const e of states) e.hidden = !e.dataset.state.split(' ').includes(now);
  for (const a of strip.querySelectorAll('a[href^="#"]'))
    a.getAttribute('href') === '#' + now ? a.setAttribute('aria-current', 'true') : a.removeAttribute('aria-current');
  document.dispatchEvent(new CustomEvent('state', { detail: now }));
  scrollTo(0, 0);
}
const dark = document.createElement('button');
dark.textContent = 'Light or dark';
dark.onclick = () => {
  const r = document.documentElement;
  const is = r.dataset.theme || (matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light');
  r.dataset.theme = is === 'dark' ? 'light' : 'dark';
  try { localStorage.theme = r.dataset.theme; } catch {}
};
strip.append(dark);
try { if (localStorage.theme) document.documentElement.dataset.theme = localStorage.theme; } catch {}
addEventListener('hashchange', show);
const menu = document.querySelector('.menu');
if (menu) menu.onclick = () => menu.setAttribute('aria-expanded', document.querySelector('.side').classList.toggle('open'));
for (const b of document.querySelectorAll('[data-open]')) b.onclick = () => document.getElementById(b.dataset.open).showModal();
for (const b of document.querySelectorAll('[data-close]')) b.onclick = () => b.closest('dialog').close();
for (const b of document.querySelectorAll('[data-go]')) b.onclick = () => { b.closest('dialog')?.close(); location.hash = b.dataset.go; };
show();
