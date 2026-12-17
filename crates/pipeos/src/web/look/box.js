// The pages work without this. It opens the sidebar on a phone.
const menu = document.querySelector('.menu');
if (menu) {
  const side = document.getElementById('side');
  menu.addEventListener('click', () => {
    menu.setAttribute('aria-expanded', String(side.classList.toggle('open')));
  });
}
