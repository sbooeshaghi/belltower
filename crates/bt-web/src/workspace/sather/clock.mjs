// Keep the supplied artwork in image mode while updating its two clock hands.
const marks = await Promise.all([...document.querySelectorAll('img[data-sather-clock]')].map(async image => {
  try {
    const response = await fetch(image.src, {mode:'same-origin'});
    if (response.ok) return {image, artwork:await response.text()};
  } catch {
    // The static artwork is enough if the clock source cannot be loaded.
  }
  return null;
}));
const clocks = marks.filter(Boolean);

let timer;
function update() {
  clearTimeout(timer);
  if (document.hidden) return;
  const time = new Date();
  const minutes = time.getMinutes();
  const hour = (time.getHours() % 12) * 30 + minutes / 2;
  for (const {image, artwork} of clocks) {
    const frame = artwork.replace(/(id="(hour|minute)" transform=")rotate\([^)]+\)/g,
      (_, prefix, hand) => prefix + 'rotate(' + (hand === 'hour' ? hour : minutes * 6) + ')');
    image.src = 'data:image/svg+xml,' + encodeURIComponent(frame);
  }
  timer = setTimeout(update, 60_020 - Date.now() % 60_000);
}

if (clocks.length) {
  document.addEventListener('visibilitychange', update);
  window.addEventListener('pageshow', update);
  update();
}
