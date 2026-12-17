// The pages work without this. It opens the sidebar on a phone.
const menu = document.querySelector('.menu');
if (menu) {
  const side = document.getElementById('side');
  menu.addEventListener('click', () => {
    menu.setAttribute('aria-expanded', String(side.classList.toggle('open')));
  });
}

// What this device's clock says, for a box whose own is wrong.
for (const form of document.querySelectorAll('form[data-clock]')) {
  form.addEventListener('submit', () => { form.elements.seconds.value = Math.floor(Date.now() / 1000); });
}

// A new schedule is in this device's time zone, until somebody types another.
for (const form of document.querySelectorAll('form[data-zone]')) {
  const zone = Intl.DateTimeFormat().resolvedOptions().timeZone;
  if (zone) form.elements.zone.value = zone;
}

// A box that restarts: when it has been away and is there again, so is this
// page's next one.
if (document.querySelector('[data-restarts]')) {
  const began = Date.now();
  let away = false;
  setInterval(async () => {
    try {
      await fetch('/box.css', { cache: 'no-store', signal: AbortSignal.timeout(2500) });
      if (away || Date.now() - began > 180000) location.href = '/updates';
    } catch { away = true; }
  }, 3000);
}

// A form with data-sure is asked about before it is sent.
document.addEventListener('submit', (event) => {
  const form = event.target;
  if (!form.dataset.sure) return;
  event.preventDefault();
  const dialog = document.createElement('dialog');
  const add = (to, kind, text) => {
    const made = to.appendChild(document.createElement(kind));
    made.textContent = text;
    return made;
  };
  add(dialog, 'h2', form.dataset.sure).id = 'sure';
  dialog.setAttribute('aria-labelledby', 'sure');
  if (form.dataset.lost) add(dialog, 'p', form.dataset.lost).className = 'warn';
  const answers = add(dialog, 'div', '');
  answers.className = 'answers';
  const no = add(answers, 'button', 'Cancel');
  const yes = add(answers, 'button', event.submitter?.textContent ?? 'Yes');
  no.className = 'btn';
  yes.className = 'btn main';
  no.addEventListener('click', () => dialog.close());
  yes.addEventListener('click', () => { yes.disabled = true; form.submit(); });
  dialog.addEventListener('close', () => dialog.remove());
  document.body.append(dialog);
  dialog.showModal();
});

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
