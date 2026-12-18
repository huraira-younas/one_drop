// The splash in index.html shows until the first state arrives, so the
// window is never blank or the wrong colour while the app starts.

let gone = false;

export function hideSplash() {
  const el = document.getElementById('splash');
  if (gone || !el) return;
  gone = true;
  if (matchMedia('(prefers-reduced-motion: reduce)').matches) {
    el.remove();
    return;
  }
  el.classList.add('out');
  window.setTimeout(() => el.remove(), 260);
}
