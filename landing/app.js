const $ = selector => document.querySelector(selector);
const scene = $('.scene');
const reduced = matchMedia('(prefers-reduced-motion: reduce)');
document.querySelectorAll('.phone').forEach(phone => {
  const apple = phone.classList.contains('ios');
  phone.innerHTML = `<div class="screen">
    <div class="status">${apple ? '9:41' : 'Android'}
      <svg viewBox="0 0 48 14"><path d="M0 12 13 1v11zm16-8q8-7 16 0l-8 9Z"/><rect x="34" y="3" width="13" height="9" rx="2"/></svg>
    </div>
    <div class="date">Monday, June 9</div>
    <div class="clock">${apple ? '9:41' : '09<br>41'}</div>
    <div class="shortcuts">
      <svg viewBox="0 0 24 24"><path d="M6 3h12v5l-4 5v8h-4v-8L6 8Zm0 4h12"/></svg>
      <svg viewBox="0 0 24 24"><path d="M2 7h5l2-3h6l2 3h5v13H2Z"/><circle cx="12" cy="13" r="4"/></svg>
    </div></div>`;
});
scene.onpointermove = event => {
  if (reduced.matches || event.pointerType !== 'mouse') return;
  const rect = scene.getBoundingClientRect();
  scene.style.setProperty('--x', (0.5-(event.clientY-rect.top)/rect.height)*10+'deg');
  scene.style.setProperty('--y', ((event.clientX-rect.left)/rect.width-0.5)*12+'deg');
};
scene.onpointerleave = () => scene.removeAttribute('style');
$('.result').onclick = async function () {
  this.disabled = true;
  scene.classList.add('testing');
  $('.result span').textContent = 'Checking devices';
  for (const count of [0,1]) {
    $('.result strong').textContent = count + '/2';
    await new Promise(resolve => setTimeout(resolve,1150));
  }
  $('.result strong').textContent = '2/2';
  $('.result span').textContent = 'All tests passed';
  scene.classList.remove('testing');
  this.disabled = false;
};
const panels = [
  ['live','Tap, type and swipe on Android and iPhone in the same window.'],
  ['take-over','Pause agent input on one device while you investigate, then hand it back.'],
  ['test','Run one scenario on up to eight devices in parallel and replay only the failures.']
];
document.querySelectorAll('[data-tab]').forEach(button => {
  button.onclick = () => {
    const [image, description] = panels[button.dataset.tab];
    document.querySelectorAll('[data-tab]').forEach(tab => tab.setAttribute('aria-pressed', tab === button));
    $('#caption').textContent = description;
    $('#shot').src = image+'.webp';
    $('#shot').alt = 'Studio — '+button.textContent;
    if (!reduced.matches) $('#shot').animate([{opacity:0.4,transform:'translateY(15px)'},{opacity:1,transform:'none'}],350);
  };
});
$('[data-tab]').click();
const builds = {'macOS · Apple silicon':'macos-arm64','macOS · Intel':'macos-x64','Windows & Linux · x64':'x64'};
for(const [label,arch] of Object.entries(builds)){
  $('#builds').insertAdjacentHTML('beforeend',`<a href="https://github.com/nassim-arifette/mobile-runner/releases/download/v0.1.0/mobile-runner-0.1.0-${arch}.zip">${label}<svg><use href="#down"/></svg></a>`);
}
document.querySelectorAll('[data-open]').forEach(button => {
  button.onclick = () => {
    document.getElementById(button.dataset.open).showModal();
    if(button.dataset.open === 'demo') $('video').play().catch(()=>{});
  };
});
$('#demo').onclose = () => $('video').pause();
document.querySelectorAll('dialog').forEach(dialog => {
  dialog.querySelector('.close').onclick = () => dialog.close();
  dialog.onclick = event => { if(event.target === dialog) dialog.close(); };
});
$('nav').onclick = event => {
  const open = event.target === $('.menu') && !$('nav').classList.contains('open');
  $('nav').classList.toggle('open',open);
  $('.menu').setAttribute('aria-expanded',open);
};
