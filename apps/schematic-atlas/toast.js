/** A short notice, above any open dialog. */
let timer = null;
export function toast(message, kind = 'info') {
  const node = document.querySelector('#toast');
  clearTimeout(timer);
  // Showing it again moves it above a dialog opened since the last one.
  if (node.matches(':popover-open')) node.hidePopover();
  node.textContent = message; node.dataset.kind = kind; node.hidden = false; node.showPopover();
  timer = setTimeout(() => { node.hidePopover(); node.hidden = true; }, kind === 'error' ? 6000 : 2600);
}
