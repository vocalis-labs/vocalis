'use strict';
// Retry popup. The window never takes focus, so "Retry" pastes straight into
// the app the person was typing in.

const api = window.vocalis;
const $ = (id) => document.getElementById(id);
const toast = $('toast');
const title = $('title');
const detail = $('detail');
const meta = $('meta');
const mark = $('mark');
const retry = $('retry');
const copy = $('copy');
let current = null;

$('close').innerHTML = window.icon('x', 16);

function setRetryLabel(text, iconName) {
  retry.innerHTML = (iconName ? window.icon(iconName, 14) : '') + '<span></span>';
  retry.querySelector('span').textContent = text;
}

function render(p) {
  current = p;
  toast.dataset.kind = p.partial ? 'partial' : 'failed';
  mark.innerHTML = window.icon('circle-alert', 16);
  title.textContent = p.partial ? 'Inserted without cleanup' : 'Dictation didn’t go through';
  detail.textContent = p.message || '';
  const bits = [];
  if (p.canRetry) bits.push('Recording saved');
  if (p.more) bits.push(`${p.more} more in History`);
  meta.textContent = bits.join(' · ');
  retry.hidden = !p.canRetry;
  retry.disabled = false;
  setRetryLabel('Retry', 'rotate-ccw');
  copy.hidden = !p.hasRaw || p.partial;
  copy.disabled = false;
  copy.textContent = 'Copy transcript';
  toast.dataset.open = 'true';
}

retry.addEventListener('click', async () => {
  if (!current || !current.id) return;
  const shown = current;
  retry.disabled = true;
  copy.disabled = true;
  setRetryLabel('Retrying…');
  const r = await api.action('retry', shown.id);
  // A newer failure replaced this card while retrying: leave it alone.
  if (current !== shown) return;
  if (r && r.ok) {
    toast.dataset.kind = 'ok';
    mark.innerHTML = window.icon('check', 16);
    title.textContent = r.replaced ? 'Replaced with the cleaned-up text' : 'Inserted at your cursor';
    detail.textContent = r.text || '';
    meta.textContent = '';
    retry.hidden = true;
    copy.hidden = true;
  } else {
    detail.textContent = (r && r.error) || 'Retry failed';
    retry.disabled = false;
    copy.disabled = false;
    setRetryLabel('Try again', 'rotate-ccw');
  }
});

copy.addEventListener('click', async () => {
  if (!current) return;
  const r = await api.action('copy-raw', current.id);
  if (r && r.ok) copy.textContent = 'Copied';
});

$('close').addEventListener('click', () => api.action('dismiss'));
$('history').addEventListener('click', () => api.action('open-history'));
toast.addEventListener('mouseenter', () => api.action('hover'));

api.onShow(render);
api.onHide(() => {
  toast.dataset.open = 'false';
});
