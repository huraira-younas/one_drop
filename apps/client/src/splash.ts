// The splash in index.html shows until the first state arrives, so the
// window is never blank or the wrong colour while the app starts. It stays
// long enough for its own entrance to finish, then its mark flies into the
// header's logo (like a Flutter Hero) while the page comes in behind it.

/** The splash's entrance (index.html) is over by then. */
const MIN_MS = 860;
/** The flight into the header. */
const FLY_MS = 620;
/** A spring that settles with a slight overshoot. */
const SPRING =
  'linear(0, 0.037, 0.126, 0.244, 0.372, 0.497, 0.612, 0.713, 0.798, 0.867, 0.920, 0.960, 0.989, 1.008, 1.020, 1.026, 1.028, 1.028, 1.026, 1.022, 1.019, 1.015, 1.012, 1.009, 1.006, 1.004, 1.003, 1.001, 1.001, 1.000, 1.000, 0.999, 1)';

let gone = false;

const reduced = () => matchMedia('(prefers-reduced-motion: reduce)').matches;

function done(el: HTMLElement) {
  document.documentElement.classList.remove('booting');
  el.remove();
}

export function hideSplash() {
  const el = document.getElementById('splash');
  if (gone || !el) return;
  gone = true;
  if (reduced()) {
    done(el);
    return;
  }
  // Two frames later, so the app has drawn itself before the flight starts
  // and the flight's first frames are not lost to that work.
  window.setTimeout(
    () => requestAnimationFrame(() => requestAnimationFrame(() => leave(el))),
    Math.max(0, MIN_MS - performance.now()),
  );
}

function leave(el: HTMLElement) {
  // The app's entrance plays as the splash goes.
  document.documentElement.classList.remove('booting');
  el.classList.add('out');
  const mark = el.querySelector<HTMLElement>('.sp-logo');
  const target = [...document.querySelectorAll<SVGElement>('.brand .logo')].find(
    (t) => t.getBoundingClientRect().width > 0,
  );
  if (!mark || !target || typeof mark.animate !== 'function') {
    el.classList.add('fade');
    window.setTimeout(() => el.remove(), 500);
    return;
  }
  const a = mark.getBoundingClientRect();
  const b = target.getBoundingClientRect();
  const dx = b.left + b.width / 2 - (a.left + a.width / 2);
  const dy = b.top + b.height / 2 - (a.top + a.height / 2);
  const scale = b.width / a.width;
  target.style.opacity = '0';
  let easing = SPRING;
  try {
    mark.animate([{ transform: 'none' }], { duration: 1, easing: SPRING });
  } catch {
    easing = 'cubic-bezier(0.25, 1.15, 0.5, 1)';
  }
  // Only transform moves, so the flight runs off the main thread.
  const flight = mark.animate([{ transform: 'none' }, { transform: `translate(${dx}px, ${dy}px) scale(${scale})` }], {
    duration: FLY_MS,
    easing,
    fill: 'forwards',
  });
  const land = () => {
    target.style.opacity = '';
    el.remove();
  };
  flight.onfinish = land;
  flight.oncancel = land;
}
