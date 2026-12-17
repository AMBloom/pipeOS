// The pages work without this. It opens the sidebar on a phone.
const menu = document.querySelector('.menu');
if (menu) {
  const side = document.getElementById('side');
  menu.addEventListener('click', () => {
    menu.setAttribute('aria-expanded', String(side.classList.toggle('open')));
  });
}

// What changes by itself is asked for again, and put in place when it is
// different, unless somebody is using it. It is a page of this box, so what
// comes is markup the box has made safe already.
for (const part of document.querySelectorAll('[data-live]')) {
  let last = null;
  setInterval(async () => {
    if (document.hidden || part.contains(document.activeElement)) return;
    try {
      const answer = await fetch(part.dataset.live, { redirect: 'error' });
      const text = answer.ok ? await answer.text() : null;
      if (text !== null && text !== last) {
        // what somebody took the tick from stays without
        const off = [...part.querySelectorAll('input[type=checkbox]:not(:checked)')].map((box) => box.name);
        part.innerHTML = last = text;
        for (const box of part.querySelectorAll('input[type=checkbox]')) if (off.includes(box.name)) box.checked = false;
      }
    } catch { /* the box is away for a moment; the next time tells */ }
  }, 2000);
}
