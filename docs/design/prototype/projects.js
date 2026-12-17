/* Projects prototype.
   A project is a named group of repositories stored by GitWarp. One window shows one repository at a time; the Project panel (sidebar) or the tab strip switches between them.
   Scenes: project window (panel | tabs), overview, bulk run, New project, Open folder with several repositories, rescan, Welcome with projects, Add repository.
   State lives in memory. URL params: ?scene=<id>&layout=tabs&theme=light&state=<dialog state>. */
(function () {
  const G = window.GL, D = window.GLD, ic = G.ic, esc = G.esc;
  const Q = new URLSearchParams(location.search);
  if (Q.get('theme') && G.THEMES[Q.get('theme')]) G.setTheme(Q.get('theme'));

  /* ---------- data ---------- */
  const PROJ = { name: 'web-platform', folder: '~/work/web-platform' };
  const BASE = [
    { id: 'api', name: 'api', path: '~/work/web-platform/api', branch: 'main', chg: 3, ahead: 2, behind: 0, fetched: 4, last: ['Add connection pool timeout', 22], commits: 21, sel: 0, files: [['M', 'src/db/pool.rs'], ['M', 'src/config.rs'], ['A', 'migrations/0042_pool_timeout.sql']] },
    { id: 'web', name: 'web', path: '~/work/web-platform/web', branch: 'feat/checkout', chg: 0, ahead: 0, behind: 4, fetched: 4, last: ['Checkout: validate the shipping step', 95], commits: 148, sel: 3, files: [] },
    { id: 'mobile', name: 'mobile', path: '~/work/web-platform/mobile', branch: 'develop', chg: 7, ahead: 0, behind: 0, fetched: 38, last: ['Bump React Native to 0.76', 300], commits: 1204, sel: 5, files: [['M', 'app/App.tsx'], ['M', 'app/screens/Cart.tsx'], ['M', 'app/screens/Checkout.tsx'], ['A', 'app/screens/Payment.tsx'], ['M', 'package.json'], ['D', 'app/legacy/OldCart.tsx'], ['U', 'notes.txt']] },
    { id: 'infra', name: 'infra', path: '~/work/web-platform/infra', branch: 'main', chg: 0, ahead: 0, behind: 0, fetched: 38, last: ['Terraform: bump provider versions', 1500], commits: 312, sel: 2, files: [] },
    { id: 'shared', name: 'shared', path: '~/work/web-platform/libs/shared', branch: 'main', chg: 0, ahead: 1, behind: 1, fetched: 4, last: ['Export the Money type', 700], commits: 87, sel: 7, files: [] },
    { id: 'docsite', name: 'docs-site', path: '~/sites/docs-site', branch: 'main', chg: 1, ahead: 0, behind: 0, fetched: 2900, last: ['Fix a broken link in the intro', 2900], commits: 56, sel: 1, files: [['M', 'docs/getting-started.md']] }
  ];
  let REPOS = JSON.parse(JSON.stringify(BASE));
  const RECENT_REPOS = [['gitwarp', 'main'], ['dotfiles', 'master'], ['tree-sitter-rust', 'master']];
  let PROJECTS = [
    { name: 'web-platform', repos: 6, where: '~/work/web-platform', agg: [3, 5], last: 'api', when: '12 min ago' },
    { name: 'home-lab', repos: 3, where: '3 locations', agg: [0, 0, 1], last: 'ansible', when: 'yesterday' }
  ];
  const FOUND = [['api', 'api', 'main'], ['web', 'web', 'feat/checkout'], ['mobile', 'mobile', 'develop'], ['infra', 'infra', 'main'], ['shared', 'libs/shared', 'main']];
  const NEWFOUND = [['deploy-scripts', 'tools/deploy-scripts', 'main'], ['spike-gql', 'experiments/spike-gql', 'main']];

  /* ---------- state ---------- */
  const SCENES = [['window', 'Project window'], ['overview', 'Overview'], ['bulk', 'Bulk operation: Pull all'], ['new', 'New project dialog'], ['openfolder', 'Open folder with several repositories'], ['rescan', 'Rescan: new repositories, missing folder'], ['welcome', 'Welcome with projects'], ['add', 'Add repository to project'], ['menus', 'Menu bar: File and Project (Planned)'], ['switch', 'Switch Project picker (Planned)']];
  const SUBS = {
    new: [['found', 'Found 5 repositories'], ['scanning', 'Scanning'], ['none', 'Nothing found'], ['self', 'Folder is a repository'], ['dup', 'Name already exists']],
    menus: [['file', 'File menu open'], ['project', 'Project menu open'], ['project-none', 'Project menu, no project open']],
    switch: [['list', 'List'], ['filter', 'Filter "home"'], ['empty', 'No saved projects']],
    add: [['ok', 'Valid folder'], ['notgit', 'Not a git repository'], ['dup', 'Already in this project'], ['linked', 'Linked worktree']]
  };
  let scene = SCENES.some((s) => s[0] === Q.get('scene')) ? Q.get('scene') : 'window';
  let layout = Q.get('layout') === 'tabs' ? 'tabs' : 'panel';
  let sub = Q.get('state') || '';
  let cur = 'api', collapsed = false, banner = false, ovSel = new Set(), grpClosed = new Set();
  let run = null, lastRun = null, win = null, sh = null, host = null;

  const byId = (id) => REPOS.find((r) => r.id === id);
  const shown = () => REPOS.filter((r) => !r.hidden);
  const plural = (n, w) => `${n} ${n === 1 ? w : w.replace(/y$/, 'ie') + 's'}`;
  const toast = (m, k, o) => G.toast(win, m, k || 'info', o);
  const base = (p) => p.replace(/\/+$/, '').split('/').pop();

  /* ---------- glyphs: icon / number, never colour alone ---------- */
  const abHTML = (r) => (r.ahead || r.behind ? `<span class="st-ab" data-tip="${[r.ahead ? r.ahead + ' to push' : '', r.behind ? r.behind + ' to pull' : ''].filter(Boolean).join(', ')}">${r.ahead ? '↑' + r.ahead : ''}${r.behind ? '↓' + r.behind : ''}</span>` : '');
  function glyphs(r, dot) {
    if (r.missing) return `<span class="st-gone" data-tip="Folder is missing" aria-label="Folder is missing">${ic('warn', 12)}</span>`;
    let h = '';
    if (r.st === 'run') h += `<span class="st-run" aria-label="Running">${ic('fetch', 12, 'spin')}</span>`;
    else if (r.st === 'err') h += `<span class="st-err" data-tip="${esc(r.msg)}" aria-label="Failed">${ic('err', 12)}</span>`;
    if (r.chg) h += `<span class="st-chg" data-tip="${plural(r.chg, 'changed file')}">${dot ? '<i class="pj-dot"></i>' : ic('edit', 12)}${r.chg}</span>`;
    return h + abHTML(r);
  }
  const statusText = (r) => [r.missing ? '' : r.branch, r.missing ? 'folder missing' : '', r.chg ? r.chg + ' changed' : '', r.ahead ? '↑' + r.ahead : '', r.behind ? '↓' + r.behind : ''].filter(Boolean).join(' · ');

  /* ---------- page chrome ---------- */
  const opt = (list, v) => list.map(([k, l]) => `<option value="${k}"${k === v ? ' selected' : ''}>${l}</option>`).join('');
  G.stagebar(`<label class="scn" style="display:inline-flex;gap:8px;align-items:center;font-size:12px">Scene <select id="s-scene" aria-label="Scene">${opt(SCENES, scene)}</select></label>
    <label class="scn" style="display:inline-flex;gap:8px;align-items:center;font-size:12px;margin-left:8px">Layout <select id="s-layout" aria-label="Layout"><option value="panel"${layout === 'panel' ? ' selected' : ''}>Sidebar panel</option><option value="tabs"${layout === 'tabs' ? ' selected' : ''}>Tabs</option></select></label>
    <label class="scn" id="l-sub" style="display:inline-flex;gap:8px;align-items:center;font-size:12px;margin-left:8px" hidden>Dialog state <select id="s-sub" aria-label="Dialog state"></select></label>
    <button class="btn btn-sm" id="b-replay" style="margin-left:8px" hidden></button><span class="muted" style="font-size:12px;margin-left:12px">1200×800</span>`);
  const stage = G.h('<div class="stage"><div class="winwrap"></div></div>');
  document.body.appendChild(stage);
  host = stage.firstChild;
  document.body.appendChild(G.h(`<p class="cap-line">A project is a named group of repositories that GitWarp stores itself (nothing is written into your repositories). Create one from a folder scan, from repositories anywhere on disk, or both. One window shows one repository at a time; switching in the Project panel (or the tab strip, see Layout) is instant and every repository keeps its own state: selected commit, filters, scroll. Fetch all, Pull all and Push all run per repository in parallel (at most 4 at a time) and report one outcome per repository, with skipped and failed repositories explained. Nothing is ever committed across repositories: the overview lists local changes of all of them, but each commit is made in its own repository. The switcher shortcut is Ctrl+Alt+R (free in Settings → Keybindings). File holds windows and single repositories; the Project menu holds everything about projects; Switch Project (Ctrl+Alt+P) lists saved projects from any window. The Repository menu is unchanged: in a project window its items act on the shown repository.</p>`));
  document.title = 'GitWarp — Projects';
  const selScene = document.getElementById('s-scene'), selLayout = document.getElementById('s-layout'), selSub = document.getElementById('s-sub'), lSub = document.getElementById('l-sub'), bRep = document.getElementById('b-replay');

  function syncBar() {
    selScene.value = scene; selLayout.value = layout;
    selLayout.disabled = scene !== 'window';
    const list = SUBS[scene];
    lSub.hidden = !list;
    if (list) { if (!list.some((x) => x[0] === sub)) sub = list[0][0]; selSub.innerHTML = opt(list, sub); }
    bRep.hidden = !(scene === 'bulk' || scene === 'overview' || list || scene === 'rescan');
    bRep.textContent = scene === 'bulk' ? 'Replay run' : list ? 'Reopen dialog' : scene === 'rescan' ? 'Show banner again' : 'Reset state';
  }
  function setScene(s) { scene = s; sub = ''; render(); }
  selScene.addEventListener('change', () => setScene(selScene.value));
  selLayout.addEventListener('change', () => { layout = selLayout.value; render(); });
  selSub.addEventListener('change', () => { sub = selSub.value; render(); });
  bRep.addEventListener('click', () => { if (scene === 'bulk' || scene === 'overview') { resetRepos(); render(); } else if (scene === 'rescan') { render(); } else render(); });

  function resetRepos() { stopRun(); REPOS = JSON.parse(JSON.stringify(BASE)); ovSel = new Set(); }

  /* ---------- render a scene ---------- */
  function render() {
    stopRun(); if (scene === 'bulk') resetRepos();
    if (scene !== 'bulk' && scene !== 'overview') { REPOS.forEach((r) => { r.st = ''; r.msg = ''; }); }
    if (closePk) closePk();
    host.innerHTML = ''; host.style.width = host.style.height = '';
    banner = scene === 'rescan';
    REPOS.forEach((r) => { if (r.id === 'docsite') r.missing = scene === 'rescan'; });
    syncBar();
    if (scene === 'welcome') buildWelcome(); else buildWindow();
    G.initTips(win); G.fit(win);
    if (scene === 'new') newDialog(sub);
    else if (scene === 'openfolder') openFolderDialog();
    else if (scene === 'add') addDialog(sub);
    else if (scene === 'menus') menusScene(sub);
    else if (scene === 'switch') switchPicker(sub);
    else if (scene === 'bulk') setTimeout(() => { if (win && win.isConnected && scene === 'bulk') runBulk('pull'); }, 350);
  }

  /* ---------- project window ---------- */
  function under(el) { const r = el.getBoundingClientRect(), w = win.getBoundingClientRect(), s = w.width / win.offsetWidth || 1; return { at: { x: (r.left - w.left) / s, y: (r.bottom - w.top) / s + 2 } }; }
  const inOverview = () => scene === 'overview' || scene === 'bulk';

  function buildWindow() {
    sh = G.shell({ host, w: 1200, h: 800, view: inOverview() ? 'overview' : 'history', statusInfo: '' });
    win = sh.win;
    const q = (s) => win.querySelector(s);
    const rb = q('[data-act=repo]'), nb = rb.cloneNode(true);
    rb.replaceWith(nb);
    nb.dataset.tip = 'Switch repository in project'; nb.dataset.kbd = 'Ctrl Alt R'; nb.setAttribute('aria-haspopup', 'menu');
    nb.addEventListener('click', () => switcherMenu(nb));
    /* Overview row above History */
    const vn = q('.vnav');
    vn.insertAdjacentHTML('afterbegin', `<button class="vrow${inOverview() ? ' on' : ''}" data-view="overview" data-tip="Overview of all repositories in the project"${inOverview() ? ' aria-current="page"' : ''}>${ic('tasklist', 14)}<span class="vl">Overview</span></button>`);
    const goNav = (e) => {
      const b = e.target.closest('[data-view]'); if (!b) return;
      e.stopImmediatePropagation(); e.preventDefault();
      const v = b.dataset.view;
      if (v === 'overview') { if (!inOverview()) setScene('overview'); }
      else if (v === 'history') { if (inOverview()) setScene('window'); }
      else toast(`${v === 'changes' ? 'Changes' : 'Worktrees'} of ${cur} — drawn in ${v === 'changes' ? 'changes' : 'worktrees'}.html`, 'info');
    };
    vn.addEventListener('click', goNav, true); q('.tb-views').addEventListener('click', goNav, true);
    if (layout === 'panel') {
      const p = G.h('<section class="pj-panel" aria-label="Project"></section>');
      q('.sidebar').insertBefore(p, vn); sh.panel = p;
    } else {
      const t = G.h('<div class="pj-tabs" role="tablist"></div>');
      q('.titlebar').after(t); sh.tabs = t;
      win.style.gridTemplateRows = 'var(--bar) 30px minmax(0, 1fr) var(--status)';
    }

    win.addEventListener('click', onClick);
    win.addEventListener('dblclick', onDbl);
    win.addEventListener('contextmenu', onCtx);
    win.addEventListener('auxclick', (e) => { const t = e.target.closest('.pj-tab'); if (t && e.button === 1) { e.preventDefault(); hideTab(t.dataset.repo); } });
    win.addEventListener('keydown', (e) => { if (e.key === 'Enter') { const n = e.target.closest('.pj-row,.pj-tab'); if (n) openRepo(n.dataset.repo); } });
    if (scene === 'menus' || scene === 'switch') addMenuBar();
    drawAll();
  }

  function drawAll() {
    if (!sh || !win.isConnected || scene === 'welcome') return;
    const r = byId(cur), q = (s) => win.querySelector(s);
    const rb = q('[data-act=repo]');
    rb.innerHTML = `${ic('box', 14)}<span class="tb-proj">${esc(PROJ.name)}</span><span class="tb-slash">/</span><b class="tb-name">${esc(r.name)}</b>${ic('chevD', 12)}`;
    q('#tb-branch').textContent = r.missing ? '—' : r.branch;
    const wtn = q('[data-shell-wt] .tb-name'); if (wtn) wtn.textContent = r.name;
    const pc = q('[data-act=pull] .counter'), uc = q('[data-act=push] .counter');
    pc.hidden = !r.behind; pc.textContent = '↓' + r.behind; uc.hidden = !r.ahead; uc.textContent = '↑' + r.ahead;
    win.querySelectorAll('.tree .node[data-kind=branch]').forEach((n) => { const c = n.dataset.name === r.branch; n.classList.toggle('cur', c); });
    sh.setStatus({ info: inOverview() ? plural(REPOS.length, 'repository') + ' in ' + PROJ.name : plural(r.commits, 'commit') + ' loaded' });
    if (sh.panel) drawPanel();
    if (sh.tabs) drawTabs();
    drawCenter();
  }

  function rowHTML(r) {
    const on = r.id === cur, sel = on && !inOverview();
    return `<div class="node pj-row${on ? ' cur' : ''}${sel ? ' sel' : ''}${r.missing ? ' gone' : ''}" role="option" tabindex="0" data-repo="${r.id}" aria-selected="${sel}"${on ? ' aria-current="true"' : ''} data-tip="${esc(r.missing ? r.path + '\nFolder is missing' : r.path)}">${ic(r.missing ? 'warn' : 'repo', 14)}<span class="nlabel od-truncate">${esc(r.name)}</span><span class="pj-br mono od-truncate">${r.missing ? '' : esc(r.branch)}</span><span class="tail">${glyphs(r)}</span></div>`;
  }
  function drawPanel() {
    const p = sh.panel;
    p.innerHTML = `<div class="pj-head"><button class="pj-twisty" data-pj="collapse" aria-expanded="${!collapsed}" aria-label="${collapsed ? 'Expand' : 'Collapse'} project panel" data-tip="${collapsed ? 'Expand' : 'Collapse'} the project panel">${ic(collapsed ? 'chevR' : 'chevD', 12)}</button><span class="pj-name od-truncate" data-tip="${esc(PROJ.folder)}">${esc(PROJ.name)}</span><span class="od-fill"></span>
      <button class="btn btn-icon btn-ghost btn-xs" data-pj="fetchall" data-tip="Fetch all repositories" aria-label="Fetch all repositories">${ic('fetch', 14)}</button>
      <button class="btn btn-icon btn-ghost btn-xs" data-pj="pullall" data-tip="Pull all repositories" aria-label="Pull all repositories">${ic('down', 14)}</button>
      <button class="btn btn-icon btn-ghost btn-xs" data-pj="more" data-tip="Project actions" aria-label="Project actions" aria-haspopup="menu"><span class="pj-dots" aria-hidden="true">…</span></button></div>
      ${collapsed ? '' : `${banner ? bannerHTML() : ''}<div class="pj-list" role="listbox" aria-label="Repositories in ${esc(PROJ.name)}">${REPOS.map(rowHTML).join('')}</div>`}`;
  }
  const bannerHTML = () => `<div class="pj-banner" role="status"><div class="row">${ic('info', 14)}<span><b>2 new repositories</b> in ${esc(PROJ.folder)}</span></div><div class="acts"><button class="btn btn-sm btn-primary" data-pj="banner-add">Add</button><button class="btn btn-sm" data-pj="banner-x">Dismiss</button></div></div>`;

  function tabHTML(r) {
    const on = r.id === cur;
    return `<div class="pj-tab${on ? ' on' : ''}${r.missing ? ' gone' : ''}" role="tab" tabindex="0" aria-selected="${on}" data-repo="${r.id}" data-tip="${esc(r.missing ? r.path + '\nFolder is missing' : r.path)}">${ic(r.missing ? 'warn' : 'repo', 12, 'rp')}<span class="tn">${esc(r.name)}</span>${glyphs(r, true)}<button class="pj-tx" data-pj="tabx" aria-label="Hide ${esc(r.name)} from tabs" data-tip="Hide from tabs\nThe repository stays in the project">${ic('x', 10)}</button></div>`;
  }
  function drawTabs() {
    const t = sh.tabs;
    t.innerHTML = `<button class="pj-chip" data-pj="chip" data-tip="Project actions" aria-haspopup="menu">${ic('box', 14)}<span>${esc(PROJ.name)}</span>${ic('chevD', 12)}</button><span class="pj-tsep"></span>
      <div class="pj-tabscroll">${shown().map(tabHTML).join('')}</div>
      <button class="btn btn-icon btn-ghost btn-xs pj-ovf" data-pj="overflow" data-tip="All repositories in the project" aria-label="All repositories" aria-haspopup="menu" hidden>${ic('chevD', 12)}</button>
      <button class="btn btn-icon btn-ghost btn-xs" data-pj="addtab" data-tip="Add repository…" aria-label="Add repository">${ic('plus', 14)}</button><span class="od-fill"></span>
      <span class="hint"><span class="kbd">Ctrl Tab</span> next · middle-click hides a tab</span>`;
    const sc = t.querySelector('.pj-tabscroll'), ov = t.querySelector('.pj-ovf');
    ov.hidden = !(sc.scrollWidth > sc.clientWidth + 1 || REPOS.some((r) => r.hidden));
  }

  function drawCenter() {
    const r = byId(cur), c = sh.center;
    if (inOverview()) { c.innerHTML = overviewHTML(); return; }
    if (r.missing) {
      c.innerHTML = `<div class="empty" style="flex:1"><div class="ei" style="color:var(--warning)">${ic('warn', 22)}</div><h4>The folder of ${esc(r.name)} is missing</h4><div class="muted mono" style="font-size:var(--fs-sm)">${esc(r.path)}</div><div class="od-row" style="gap:8px;justify-content:center"><button class="btn" data-pj="locate" data-repo="${r.id}">${ic('folder', 14)}Locate…</button><button class="btn" data-pj="rmrepo" data-repo="${r.id}">Remove from project</button></div></div>`;
      return;
    }
    c.innerHTML = '<div class="hist-host" style="display:flex;flex-direction:column;flex:1;min-width:0;min-height:0"></div>';
    const rr = r;
    G.history(c.firstChild, G.commits, { gw: 112, sel: rr.sel, onSelect: (cm) => { rr.sel = G.commits.indexOf(cm); } });
  }

  function openRepo(id) {
    const r = byId(id); if (!r) return;
    cur = id;
    if (inOverview()) { scene = 'window'; sub = ''; render(); } else drawAll();
  }
  function hideTab(id) {
    if (shown().length < 2) { toast('At least one repository stays in the tab strip', 'info'); return; }
    const r = byId(id); r.hidden = true;
    if (cur === id) cur = shown()[0].id;
    drawAll(); toast(`${r.name} hidden from tabs. It is still in the project.`, 'info');
  }

  /* ---------- menus ---------- */
  function switcherMenu(el) {
    const items = [{ header: PROJ.name }].concat(REPOS.map((r) => ({ label: r.name, icon: r.id === cur ? 'check' : r.missing ? 'warn' : 'repo', hint: statusText(r), onClick: () => openRepo(r.id) })));
    items.push({ header: 'Recent' });
    RECENT_REPOS.forEach(([n, b]) => items.push({ label: n, icon: 'folder', hint: b, onClick: () => toast(`${n} opens as a single repository (no project)`, 'info') }));
    items.push({ sep: 1 }, { label: 'Open repository…', icon: 'folder', key: 'Ctrl O', onClick: () => D.openIn('open', win) }, { label: 'Open project…', icon: 'box', onClick: () => openFolderDialog() });
    G.menu(win, null, items, under(el));
  }
  function projMenu(el, top) {
    const items = [];
    if (top) items.push({ label: 'Fetch all', icon: 'fetch', onClick: () => runBulk('fetch') }, { label: 'Pull all', icon: 'down', onClick: () => runBulk('pull') });
    items.push({ label: 'Push all', icon: 'up', onClick: () => runBulk('push') },
      { label: 'Add repository…', icon: 'plus', onClick: () => addDialog('ok') },
      { label: 'Rescan folder', icon: 'sync', onClick: () => { toast('Scanning ' + PROJ.folder + '…', 'info'); setTimeout(() => { banner = true; drawAll(); toast('2 new repositories found', 'info'); }, 800); } },
      { label: 'Rename project…', icon: 'edit', onClick: () => renameDialog() },
      { label: 'Open overview', icon: 'tasklist', onClick: () => { if (!inOverview()) setScene('overview'); } },
      { label: 'Switch Project…', icon: 'box', key: 'Ctrl Alt P', planned: true, onClick: () => switchPicker('list') },
      { sep: 1 },
      { label: 'Close project', icon: 'x', onClick: () => { toast('Project closed. Back to Welcome.', 'info'); setTimeout(() => setScene('welcome'), 500); } },
      { label: 'Remove project…', icon: 'trash', danger: true, onClick: () => removeProjectDialog(PROJ.name, () => { PROJECTS = PROJECTS.filter((p) => p.name !== PROJ.name); setScene('welcome'); }) });
    G.menu(win, null, items, under(el));
  }
  function repoCtx(e, id) {
    const r = byId(id); if (!r) return;
    const items = r.missing
      ? [{ label: 'Locate…', icon: 'folder', onClick: () => { r.missing = false; drawAll(); toast(`Located ${r.name}: ${r.path}`, 'ok'); } }, { sep: 1 }, { label: 'Remove from project', icon: 'trash', danger: true, onClick: () => removeRepo(id) }]
      : [{ label: 'Open in new window', icon: 'external', onClick: () => toast(`Opened ${r.name} in a new window`, 'info') }, { sep: 1 },
        { label: 'Fetch', icon: 'fetch', onClick: () => runBulk('fetch', [id]) }, { label: 'Pull', icon: 'down', onClick: () => runBulk('pull', [id]) }, { label: 'Push', icon: 'up', onClick: () => runBulk('push', [id]) }, { sep: 1 },
        { label: 'Reveal in file manager', icon: 'folder', onClick: () => toast('Revealed ' + r.path, 'info') }, { label: 'Copy path', icon: 'copy', onClick: () => toast('Copied ' + r.path, 'info') }, { sep: 1 },
        { label: 'Remove from project', icon: 'trash', danger: true, onClick: () => removeRepo(id) }];
    const el = e.target.closest('.pj-row,.pj-tab,.pj-trow'); if (el) el.classList.add('rowmenu');
    G.menu(win, e, items);
    const clr = () => { document.querySelectorAll('.rowmenu').forEach((x) => x.classList.remove('rowmenu')); };
    setTimeout(() => document.addEventListener('mousedown', clr, { once: true }), 0);
  }
  function removeRepo(id) {
    const r = byId(id);
    if (REPOS.length < 2) { toast('A project keeps at least one repository. Remove the project instead.', 'warn'); return; }
    REPOS = REPOS.filter((x) => x.id !== id); ovSel.delete(id);
    if (cur === id) cur = shown()[0].id;
    drawAll(); toast(`Removed ${r.name} from ${PROJ.name}. The folder on disk is not touched.`, 'info');
  }

  /* ---------- events in the project window ---------- */
  function onClick(e) {
    const b = e.target.closest('[data-pj]');
    if (b) {
      const k = b.dataset.pj;
      if (b.disabled) return;
      if (k === 'collapse') { collapsed = !collapsed; drawPanel(); }
      else if (k === 'fetchall') runBulk('fetch', selIds());
      else if (k === 'pullall') runBulk('pull', selIds());
      else if (k === 'pushall') runBulk('push', selIds());
      else if (k === 'more') projMenu(b, false);
      else if (k === 'chip') projMenu(b, true);
      else if (k === 'overflow') overflowMenu(b);
      else if (k === 'addtab') addDialog('ok');
      else if (k === 'tabx') { e.stopPropagation(); hideTab(b.closest('.pj-tab').dataset.repo); }
      else if (k === 'banner-add') newFoundDialog();
      else if (k === 'banner-x') { banner = false; drawAll(); }
      else if (k === 'locate') { const r = byId(b.dataset.repo); r.missing = false; drawAll(); toast(`Located ${r.name}`, 'ok'); }
      else if (k === 'rmrepo') removeRepo(b.dataset.repo);
      else if (k === 'cancelrun') cancelRun();
      else if (k === 'selall') { const all = ovSel.size === REPOS.length; ovSel = all ? new Set() : new Set(REPOS.map((r) => r.id)); drawCenter(); }
      else if (k === 'grp') { const id = b.dataset.repo; if (grpClosed.has(id)) grpClosed.delete(id); else grpClosed.add(id); drawCenter(); }
      return;
    }
    const chk = e.target.closest('.pj-trow [data-ck]');
    if (chk) { const id = chk.dataset.ck; if (ovSel.has(id)) ovSel.delete(id); else ovSel.add(id); drawCenter(); return; }
    const file = e.target.closest('.pj-file');
    if (file) { const id = file.dataset.repo; cur = id; scene = 'window'; sub = ''; render(); toast(`Changes of ${id}: ${file.dataset.file} selected (drawn in changes.html)`, 'info'); return; }
    const trow = e.target.closest('.pj-trow:not(.head)');
    if (trow) { win.querySelectorAll('.pj-trow.sel').forEach((x) => x.classList.remove('sel')); trow.classList.add('sel'); return; }
    const n = e.target.closest('.pj-row,.pj-tab');
    if (n && n.dataset.repo) openRepo(n.dataset.repo);
  }
  function onDbl(e) { const t = e.target.closest('.pj-trow:not(.head)'); if (t && !e.target.closest('[data-ck]')) openRepo(t.dataset.repo); }
  function onCtx(e) { const n = e.target.closest('.pj-row,.pj-tab,.pj-trow:not(.head)'); if (n && n.dataset.repo) { e.preventDefault(); repoCtx(e, n.dataset.repo); } }
  function overflowMenu(el) {
    G.menu(win, null, REPOS.map((r) => ({ label: r.name, icon: r.id === cur ? 'check' : r.hidden ? 'eye' : 'repo', hint: r.hidden ? 'hidden · show in tabs' : r.branch, onClick: () => { r.hidden = false; cur = r.id; drawAll(); } })), under(el));
  }
  const selIds = () => (ovSel.size && ovSel.size < REPOS.length && inOverview() ? REPOS.filter((r) => ovSel.has(r.id)).map((r) => r.id) : null);
  document.addEventListener('keydown', (e) => {
    if (!win || !win.isConnected || scene === 'welcome') return;
    if (e.ctrlKey && e.altKey && e.key.toLowerCase() === 'p') { e.preventDefault(); switchPicker('list'); }
    else if (e.ctrlKey && e.altKey && e.key.toLowerCase() === 'r') { e.preventDefault(); const b = win.querySelector('[data-act=repo]'); if (b) switcherMenu(b); }
    else if (e.ctrlKey && (e.key === 'Tab' || e.key === 'PageDown') && layout === 'tabs' && !inOverview()) {
      const v = shown(); if (!v.length) return; e.preventDefault();
      const i = v.findIndex((r) => r.id === cur); openRepo(v[(i + (e.shiftKey ? v.length - 1 : 1)) % v.length].id);
    }
  });

  /* ---------- overview ---------- */
  function stateCell(r) {
    if (r.missing) return `<span class="pj-state skip" data-tip="Folder is missing">${ic('warn', 12)}<span>Folder missing</span></span>`;
    const t = { run: ['run', ic('fetch', 12, 'spin'), (run ? { fetch: 'Fetching…', pull: 'Pulling…', push: 'Pushing…' }[run.kind] : 'Running…')], ok: ['ok', ic('check', 12), r.msg], up: ['up', ic('check', 12), r.msg], skip: ['skip', ic('info', 12), r.msg], err: ['err', ic('err', 12), 'Failed: ' + r.msg] }[r.st];
    if (!t) return `<span class="pj-state ok">${ic('check', 12)}<span>OK</span></span>`;
    return `<span class="pj-state ${t[0]}"${r.st === 'err' || r.st === 'skip' ? ` data-tip="${esc(r.msg)}"` : ''}>${t[1]}<span>${esc(t[2])}</span></span>`;
  }
  function ckHTML(on, key, label, mixed) { return `<span class="check${on ? ' on' : ''}${mixed ? ' mixed' : ''}" role="checkbox" aria-checked="${mixed ? 'mixed' : !!on}" aria-label="${esc(label)}" tabindex="0" ${key}><span class="box">${on ? ic('check', 10) : mixed ? ic('minus', 10) : ''}</span></span>`; }
  function overviewHTML() {
    const n = ovSel.size, total = REPOS.length, sub_ = n && n < total, busy = !!run;
    const lbl = (v) => (sub_ ? `${v} ${n} selected` : `${v} all`);
    const rows = REPOS.map((r) => `<div class="pj-trow${r.missing ? ' gone' : ''}" role="row" data-repo="${r.id}" data-tip="${esc(r.path)}\nDouble-click to open its History">${ckHTML(ovSel.has(r.id), `data-ck="${r.id}"`, 'Select ' + r.name)}<span class="nm">${ic(r.missing ? 'warn' : 'repo', 14)}<span class="od-truncate">${esc(r.name)}</span></span><span class="br">${r.missing ? '<span class="mut">—</span>' : `<span class="od-truncate">${ic('branch', 12)}${esc(r.branch)}</span>`}</span><span>${r.chg ? `<span class="st-chg" data-tip="${plural(r.chg, 'changed file')}">${ic('edit', 12)}${r.chg}</span>` : '<span class="mut">—</span>'}</span><span>${r.ahead || r.behind ? abHTML(r) : '<span class="mut">—</span>'}</span><span class="mut">${r.missing ? '—' : esc(G.rel(r.fetched))}</span><span class="lc"><span class="od-truncate">${esc(r.last[0])}</span><span class="t">${esc(G.rel(r.last[1]))}</span></span>${stateCell(r)}</div>`).join('');
    const groups = REPOS.filter((r) => r.chg && !r.missing).map((r) => {
      const open = !grpClosed.has(r.id);
      return `<div class="grp"><button class="pj-grp" data-pj="grp" data-repo="${r.id}" aria-expanded="${open}">${ic(open ? 'chevD' : 'chevR', 12)}${ic('repo', 14)}<b>${esc(r.name)}</b><span class="cnt">· ${plural(r.chg, 'file')}</span></button>${open ? r.files.map(([s, f]) => `<div class="pj-file" data-repo="${r.id}" data-file="${esc(f)}" data-tip="Open ${esc(f)} in the Changes view of ${esc(r.name)}"><span class="stt ${s}" aria-label="${{ M: 'Modified', A: 'Added', D: 'Deleted', U: 'Untracked' }[s]}">${s}</span><span class="od-truncate">${esc(f)}</span></div>`).join('') : ''}</div>`;
    }).join('');
    return `<div class="pj-ov" aria-live="polite">
      <div class="pj-ovhead">${ic('box', 20, 'big')}<div><h2>${esc(PROJ.name)}</h2><div class="path">${esc(PROJ.folder)} · ${plural(total, 'repository')}</div></div><span class="od-fill"></span>
        <div class="pj-acts"><button class="btn" data-pj="fetchall" ${busy ? 'disabled' : ''}>${ic('fetch', 14)}${lbl('Fetch')}</button><button class="btn" data-pj="pullall" ${busy ? 'disabled' : ''}>${ic('down', 14)}${lbl('Pull')}</button><button class="btn" data-pj="pushall" ${busy ? 'disabled' : ''}>${ic('up', 14)}${lbl('Push')}</button></div></div>
      <div class="pj-tbl" role="table" aria-label="Repositories">
        <div class="pj-trow head" role="row">${ckHTML(n === total, 'data-pj="selall"', 'Select all repositories', n > 0 && n < total)}<span>Repository</span><span>Branch</span><span>Changes</span><span data-tip="Ahead ↑ / behind ↓ the upstream branch">Sync</span><span>Last fetch</span><span>Last commit</span><span>State</span></div>${rows}</div>
      <div class="pj-sec"><h3>Local changes in all repositories</h3><p class="sub">Click a file to open it in the Changes view of its repository. There is no cross-repository commit: each repository is committed on its own.</p>
        ${groups ? `<div class="pj-chgs">${groups}</div>` : `<div class="pj-note">${ic('check', 14)}Every repository is clean.</div>`}</div></div>`;
  }

  /* ---------- bulk operations ---------- */
  const OUT = {
    pull: { api: ['up', 'Up to date'], web: ['ok', 'Pulled 4 commits'], mobile: ['skip', 'Has local changes that the pull would overwrite'], infra: ['up', 'Up to date'], shared: ['err', 'network error: could not resolve host'], docsite: ['skip', 'No upstream branch'] },
    fetch: { api: ['ok', 'Fetched'], web: ['ok', 'Fetched 2 new commits'], mobile: ['ok', 'Fetched'], infra: ['up', 'Up to date'], shared: ['err', 'network error: could not resolve host'], docsite: ['skip', 'No remote configured'] },
    push: { api: ['ok', 'Pushed 2 commits'], web: ['up', 'Nothing to push'], mobile: ['up', 'Nothing to push'], infra: ['up', 'Nothing to push'], shared: ['skip', 'Branches diverged: pull first'], docsite: ['skip', 'No upstream branch'] }
  };
  const VERB = { fetch: ['Fetching', 'Fetched'], pull: ['Pulling', 'Pulled'], push: ['Pushing', 'Pushed'] };
  function stopRun() { if (run) { run.timers.forEach(clearTimeout); run = null; } if (sh && win && win.isConnected) { const op = win.querySelector('.op'); if (op) op.hidden = true; } }
  function cancelRun() {
    if (!run) return;
    const k = run.kind; REPOS.forEach((r) => { if (r.st === 'run') r.st = ''; });
    stopRun(); refresh(); toast(`${{ fetch: 'Fetch', pull: 'Pull', push: 'Push' }[k]} cancelled`, 'info');
  }
  function refresh() { if (!win || !win.isConnected) return; if (inOverview()) { const y = win.querySelector('.pj-ov'); const top = y ? y.scrollTop : 0; drawCenter(); const n = win.querySelector('.pj-ov'); if (n) n.scrollTop = top; } if (sh.panel) drawPanel(); if (sh.tabs) drawTabs(); }
  function runBulk(kind, ids, retry) {
    if (run) return;
    ids = (ids || REPOS.filter((r) => !r.missing).map((r) => r.id)).filter((id) => byId(id) && !byId(id).missing);
    if (!ids.length) return;
    REPOS.forEach((r) => { if (ids.includes(r.id)) { r.st = ''; r.msg = ''; } });
    run = { kind, ids, timers: [], i: 0 };
    const op = win.querySelector('.op');
    const setOp = (i) => { op.hidden = false; op.innerHTML = `${ic('fetch', 12, 'spin')}<span>${VERB[kind][0]} ${i} of ${ids.length}…</span><span class="progress"><i style="width:${Math.round((i - 1) / ids.length * 100)}%"></i></span><button class="pj-lnk" data-pj="cancelrun">Cancel</button>`; };
    const step = (i) => {
      if (!run || run.kind !== kind) return;
      if (i >= ids.length) return finish();
      const r = byId(ids[i]); r.st = 'run'; setOp(i + 1); refresh();
      run.timers.push(setTimeout(() => {
        let o = OUT[kind][r.id] || ['up', 'Up to date'];
        if (retry && o[0] === 'err') o = ['ok', 'Pulled 1 commit'];
        r.st = o[0] === 'err' ? 'err' : o[0]; r.msg = o[1];
        if (o[0] === 'ok' && kind === 'pull' && r.id === 'web') r.behind = 0;
        if (o[0] === 'ok' && kind === 'pull' && retry) r.behind = 0;
        if (o[0] === 'ok' && kind === 'push') r.ahead = 0;
        if (o[0] !== 'err' && kind === 'fetch') r.fetched = 0;
        refresh(); step(i + 1);
      }, 600));
    };
    function finish() {
      run = null; op.hidden = true; refresh();
      const res = ids.map(byId), n = (s) => res.filter((r) => r.st === s).length;
      lastRun = { kind, ids };
      if (ids.length === 1) { const r = res[0]; toast(`${r.name}: ${r.msg}`, r.st === 'err' ? 'error' : r.st === 'skip' ? 'warn' : 'ok'); return; }
      const parts = [`${VERB[kind][1]} ${n('ok')} of ${ids.length}`, `${n('up')} up to date`, `${n('skip')} skipped`, `${n('err')} failed`];
      toast(parts.join(' · '), n('err') ? 'warn' : 'ok', { action: { label: 'Details', onClick: detailsDialog } });
    }
    step(0);
  }
  function detailsDialog() {
    if (!lastRun) return;
    const kind = lastRun.kind;
    D.open(win, {
      st: {}, width: 520,
      view: () => {
        const res = lastRun.ids.map(byId), failed = res.filter((r) => r.st === 'err').length;
        const rows = res.map((r) => { const k = r.st || 'up'; return `<div class="pj-res ${k}">${ic({ ok: 'check', up: 'check', skip: 'info', err: 'err' }[k] || 'check', 14)}<span class="n">${esc(r.name)}</span><span class="m">${esc(r.msg || 'Up to date')}</span></div>`; }).join('');
        return { title: `${VERB[kind][1]} results`, icon: 'tasklist', body: `<div class="picklist">${rows}</div><div class="muted" style="font-size:var(--fs-sm)">Skipped repositories are left exactly as they were. Failed ones can be retried on their own.</div>`, foot: `${D.btn('Close')}${D.btn('Retry failed', { kind: 'primary', act: 'retry', dis: !failed, icon: 'fetch' })}` };
      },
      actions: { retry: (s, api) => { api.close(); const ids = lastRun.ids.filter((id) => byId(id).st === 'err'); runBulk(kind, ids, true); return false; } }
    });
  }

  /* ---------- dialogs ---------- */
  function checklist(st, list) {
    return `<div class="picklist" role="group" aria-label="Repositories found">${list.map(([id, rel, br]) => `<div class="pj-pickrow">${D.chk('r_' + id, st['r_' + id], `<span style="font-weight:600">${esc(base(rel))}</span>`)}<span class="b">${ic('branch', 12)}${esc(br)}</span><span class="p">${esc(rel)}</span></div>`).join('')}</div>`;
  }
  const checked = (st, list) => list.filter(([id]) => st['r_' + id]).length;
  const pickHead = (st, list, text) => `<div class="pj-pickhead"><span>${text}</span><span class="od-fill"></span><button type="button" class="linkbtn" data-do="all">Select all</button><button type="button" class="linkbtn" data-do="none">Select none</button></div>`;
  const setAll = (st, list, v) => list.forEach(([id]) => { st['r_' + id] = v; });
  const initChecks = (st, list) => list.forEach(([id]) => { st['r_' + id] = true; });

  function newDialog(state) {
    const st = { folder: '~/work/web-platform', name: '', nameEdited: false, scan: 'found', extra: false, pin: true, count: 3 };
    initChecks(st, FOUND); st.r_docsite = true;
    if (state === 'scanning') st.scan = 'scanning';
    else if (state === 'none') { st.folder = '~/work/archive'; st.scan = 'none'; }
    else if (state === 'self') { st.folder = '~/work/web-platform/api'; st.scan = 'self'; }
    else if (state === 'dup') { st.name = 'home-lab'; st.nameEdited = true; }
    const resolve = (f) => (!f.trim() ? '' : /archive|empty|nothing/.test(f) ? 'none' : /\/(api|web|mobile|infra)\/?$/.test(f) ? 'self' : 'found');
    const EXIST = ['home-lab'];
    D.open(win, {
      st, width: 560,
      onOpen: (s, api) => { s.api = api; },
      onInput: (s, key) => {
        if (key === 'name') s.nameEdited = true;
        if (key === 'folder') { s.pin = false; s.scan = 'scanning'; s.count = 0; clearTimeout(s.t); s.t = setTimeout(() => { if (!s.api.el.isConnected) return; s.scan = resolve(s.folder); s.api.redraw(); }, 900); }
      },
      onClose: (s) => clearTimeout(s.t),
      view: (s) => {
        const name = s.nameEdited ? s.name : base(s.folder), dup = EXIST.includes(name.trim().toLowerCase());
        const nameErr = s.touched.name && !name.trim() ? 'A project needs a name.' : dup ? 'A project with this name already exists.' : '';
        const list = FOUND.concat(s.extra ? [['docsite', '~/sites/docs-site', 'main']] : []);
        const n = s.scan === 'found' || s.scan === 'none' ? checked(s, list) : 0;
        let scan = '';
        if (s.scan === 'scanning') scan = `<div class="od-stack" style="--od-gap:8px"><div class="dprog ind" role="progressbar" aria-label="Scan progress"><i></i></div><div class="od-row" style="gap:8px;color:var(--muted);font-size:var(--fs-sm)">${ic('fetch', 12, 'spin')}<span class="od-truncate">Scanning ${esc(s.folder)}… ${s.pin ? '3 repositories found so far' : ''}</span></div></div>`;
        else if (s.scan === 'found') scan = `${pickHead(s, list, `<b>Found ${plural(FOUND.length, 'repository')}</b> in ${esc(s.folder)}`)}${checklist(s, list)}`;
        else if (s.scan === 'none') scan = `${D.banner('info', 'No git repositories in this folder.', 'Pick another folder or add repositories one by one.')}${s.extra ? checklist(s, list.slice(5)) : ''}`;
        else if (s.scan === 'self') scan = `${D.banner('info', 'This folder is a single repository', 'This folder is a single repository. Open it as a repository, or create a project with just it and add more later.')}<div class="od-row" style="gap:8px">${D.btn('Open as repository', { act: 'openrepo' })}${D.btn('Create project with just this', { act: 'justthis' })}</div>`;
        const other = s.scan === 'found' || s.scan === 'none' ? `<div>${D.btn(s.extra ? 'Add another location…' : 'Add repository from another location…', { act: 'other', icon: 'plus' })}</div>` : '';
        const ok = name.trim() && !dup && n > 0;
        return {
          title: `New project`, icon: 'box',
          body: `${D.f('Name', 'name', D.in('name', name, 'Project name', { err: !!nameErr }), { req: 1, err: nameErr, help: 'Stored by GitWarp, not in your repositories. Defaults to the folder name.' })}
            ${D.f('Folder', 'folder', `<div class="od-row" style="gap:6px">${D.in('folder', s.folder, '~/work/my-product', { mono: 1 })}${D.btn('Browse…', { act: 'browse' })}</div>`, { help: 'Scans up to 3 levels deep. node_modules, target and .git internals are skipped; linked worktrees are not listed as separate repositories.' })}
            ${scan}${other}`,
          foot: `<span class="foot-hint">${n ? plural(n, 'repository') + ' selected' : ''}</span>${D.btn('Cancel')}${D.btn('Create project', { kind: 'primary', act: 'create', dis: !ok, def: 1 })}`
        };
      },
      actions: {
        browse: (s, api) => { api.toast('The folder picker opens here', 'info'); },
        all: (s) => { setAll(s, FOUND, true); if (s.extra) s.r_docsite = true; },
        none: (s) => { setAll(s, FOUND, false); s.r_docsite = false; },
        other: (s, api) => { if (!s.extra) { s.extra = true; s.r_docsite = true; } else api.toast('The folder picker opens here', 'info'); },
        openrepo: (s, api) => { api.close(); toast('Opened ' + base(s.folder) + ' as a single repository', 'info'); return false; },
        justthis: (s) => { s.scan = 'found'; FOUND.forEach(([id, rel]) => { s['r_' + id] = rel === base(s.folder); }); },
        create: (s, api) => { const nm = (s.nameEdited ? s.name : base(s.folder)).trim(), cnt = checked(s, FOUND.concat(s.extra ? [['docsite']] : [])); api.close(); PROJECTS = [{ name: nm, repos: cnt, where: s.folder, agg: [0, 0], last: 'api', when: 'just now' }].concat(PROJECTS.filter((p) => p.name !== nm)); scene = 'window'; sub = ''; render(); toast(`Created project ${nm} with ${plural(cnt, 'repository')}`, 'ok'); return false; }
      }
    });
  }
  function openFolderDialog() {
    const st = { name: 'web-platform' }; initChecks(st, FOUND);
    D.open(win, {
      st, width: 540,
      view: (s) => {
        const n = checked(s, FOUND), nm = s.name.trim();
        return {
          title: `This folder contains ${FOUND.length} git repositories`, icon: 'box',
          body: `<div><span class="mono">~/work/web-platform</span> is not a repository itself, but git repositories were found inside it. Open them together as one project?</div>
            ${pickHead(s, FOUND, '<b>Repositories</b> found in the folder')}${checklist(s, FOUND)}
            ${D.f('Project name', 'name', D.in('name', s.name, 'Project name'), { help: 'Named after the folder. You can rename it later.' })}
            <div class="muted" style="font-size:var(--fs-sm)">Not a product on its own? Cancel, then open one repository from inside it.</div>`,
          foot: `<span class="foot-hint">${n ? plural(n, 'repository') + ' selected' : 'Select at least one repository'}</span>${D.btn('Cancel')}${D.btn('Open as project', { kind: 'primary', act: 'open', dis: !n || !nm, def: 1 })}`
        };
      },
      actions: {
        all: (s) => setAll(s, FOUND, true), none: (s) => setAll(s, FOUND, false),
        open: (s, api) => { const nm = s.name.trim(); api.close(); scene = 'window'; sub = ''; render(); toast(`Opened ${nm} as a project with ${checked(s, FOUND)} repositories`, 'ok'); return false; }
      }
    });
  }
  function newFoundDialog() {
    const st = {}; initChecks(st, NEWFOUND);
    D.open(win, {
      st, width: 500,
      view: (s) => {
        const n = checked(s, NEWFOUND);
        return { title: `New repositories found`, icon: 'repo', body: `<div>These repositories appeared in <span class="mono">${esc(PROJ.folder)}</span> since the project was created.</div>${checklist(s, NEWFOUND)}`, foot: `<span class="foot-hint">${n ? plural(n, 'repository') + ' selected' : ''}</span>${D.btn('Cancel')}${D.btn('Add to project', { kind: 'primary', act: 'add', dis: !n, def: 1 })}` };
      },
      actions: {
        add: (s, api) => {
          NEWFOUND.filter(([id]) => s['r_' + id]).forEach(([id, rel, br]) => REPOS.push({ id, name: base(rel), path: PROJ.folder + '/' + rel, branch: br, chg: 0, ahead: 0, behind: 0, fetched: 3, last: ['Initial commit', 4000], commits: 9, sel: 0, files: [] }));
          const cnt = checked(s, NEWFOUND); banner = false; api.close(); drawAll(); toast(`Added ${plural(cnt, 'repository')} to ${PROJ.name}`, 'ok'); return false;
        }
      }
    });
  }
  function addDialog(state) {
    const dflt = { ok: '~/work/web-platform/tools', notgit: '~/work/web-platform/notes', dup: '~/work/web-platform/api', linked: '~/work/web-platform/api-hotfix' }[state] || '';
    const st = { path: dflt };
    const check = (p) => {
      p = p.trim(); if (!p) return { k: '' };
      const nm = base(p), ex = REPOS.find((r) => r.path === p || r.name === nm);
      if (ex) return { k: 'dup', name: ex.name };
      if (/hotfix|-wt\b|worktree/.test(nm)) return { k: 'linked', main: 'api' };
      if (/notes|plain|empty|scratch/.test(nm)) return { k: 'notgit' };
      return { k: 'ok', name: nm };
    };
    D.open(win, {
      st, width: 520,
      view: (s) => {
        const c = check(s.path), err = { notgit: 'This folder is not a git repository.', dup: `${c.name} is already in this project.`, linked: `This is a linked worktree of ${c.main}. Add the main repository instead.` }[c.k] || '';
        return {
          title: `Add repository to project`, icon: 'plus',
          body: `${D.f('Repository folder', 'path', `<div class="od-row" style="gap:6px">${D.in('path', s.path, '~/work/web-platform/tools', { mono: 1, err: !!err })}${D.btn('Browse…', { act: 'browse' })}</div>`, { err, help: c.k === 'ok' ? `<span class="od-row" style="gap:6px;color:var(--success)">${ic('check', 12)}<span style="color:var(--text)">Git repository found · <span class="mono">main</span></span></span>` : `It is added to <b>${esc(PROJ.name)}</b>; the folder can be anywhere on disk.` })}`,
          foot: `${D.btn('Cancel')}${D.btn('Add repository', { kind: 'primary', act: 'add', dis: c.k !== 'ok', def: 1 })}`
        };
      },
      actions: {
        browse: (s, api) => api.toast('The folder picker opens here', 'info'),
        add: (s, api) => { const c = check(s.path); api.close(); REPOS.push({ id: c.name, name: c.name, path: s.path.trim(), branch: 'main', chg: 0, ahead: 0, behind: 0, fetched: 1, last: ['Initial commit', 5000], commits: 12, sel: 0, files: [] }); if (scene === 'add') { scene = 'window'; sub = ''; render(); } else drawAll(); toast(`Added ${c.name} to ${PROJ.name}`, 'ok'); return false; }
      }
    });
  }
  function renameDialog(name, done) {
    const st = { name: name || PROJ.name };
    D.open(win, {
      st, width: 440,
      view: (s) => { const dup = s.name.trim().toLowerCase() !== (name || PROJ.name).toLowerCase() && PROJECTS.some((p) => p.name.toLowerCase() === s.name.trim().toLowerCase()); const err = dup ? 'A project with this name already exists.' : !s.name.trim() ? 'A project needs a name.' : ''; return { title: `Rename project`, icon: 'edit', body: D.f('Name', 'name', D.in('name', s.name, 'Project name', { err: !!err }), { req: 1, err }), foot: `${D.btn('Cancel')}${D.btn('Rename', { kind: 'primary', act: 'ok', dis: !!err, def: 1 })}` }; },
      actions: { ok: (s, api) => { const old = name || PROJ.name, nn = s.name.trim(); api.close(); const p = PROJECTS.find((x) => x.name === old); if (p) p.name = nn; if (!name) { PROJ.name = nn; drawAll(); } if (done) done(); toast(`Renamed to ${nn}`, 'ok'); return false; } }
    });
  }
  function removeProjectDialog(name, done) {
    D.open(win, {
      st: {}, width: 460,
      view: () => ({ title: `Remove project`, icon: 'trash', body: `<div>Remove the project <b>${esc(name)}</b> from GitWarp?</div><div class="muted">The repositories on disk are not touched.</div>`, foot: `${D.btn('Cancel')}${D.btn('Remove project', { kind: 'danger', act: 'ok' })}` }),
      actions: { ok: (s, api) => { api.close(); done(); toast(`Removed project ${name}. The repositories on disk are not touched.`, 'info'); return false; } }
    });
  }

  /* ---------- menu bar and Switch Project picker (Planned) ---------- */
  const projOpen = () => sub !== 'project-none';
  function fileMenu() {
    return [{ label: 'Open Repository…', icon: 'folder', key: 'Ctrl O', onClick: () => D.openIn('open', win) }, { label: 'Clone…', icon: 'clone', key: 'Ctrl Shift O', onClick: () => D.openIn('clone', win) },
      { label: 'New Repository…', icon: 'init', disabled: true, hint: 'Welcome only' }, { sep: 1 },
      { label: 'Close Repository', icon: 'x', key: 'Ctrl Shift W', disabled: projOpen() }, { label: 'Close Window', key: 'Ctrl W' }, { sep: 1 },
      { label: 'Settings…', icon: 'gear', key: 'Ctrl ,' }, { sep: 1 }, { label: 'Exit', key: 'Ctrl Q' }];
  }
  function projectMenu() {
    const off = !projOpen();
    return [{ label: 'New Project…', icon: 'plus', planned: true, onClick: () => newDialog('found') }, { label: 'Open Project Folder…', icon: 'folder', planned: true, onClick: () => openFolderDialog() },
      { label: 'Switch Project…', icon: 'box', key: 'Ctrl Alt P', planned: true, onClick: () => switchPicker('list') }, { sep: 1 },
      { label: 'Overview', icon: 'tasklist', planned: true, disabled: off, onClick: () => setScene('overview') }, { label: 'Fetch All', icon: 'fetch', planned: true, disabled: off }, { label: 'Pull All', icon: 'down', planned: true, disabled: off }, { label: 'Push All', icon: 'up', planned: true, disabled: off }, { sep: 1 },
      { label: 'Add Repository…', icon: 'plus', planned: true, disabled: off, onClick: () => addDialog('ok') }, { label: 'Rescan Folder', icon: 'sync', planned: true, disabled: off }, { label: 'Rename Project…', icon: 'edit', planned: true, disabled: off, onClick: () => renameDialog() }, { sep: 1 },
      { label: 'Close Project', icon: 'x', key: 'Ctrl Shift W', planned: true, disabled: off }, { label: 'Remove Project…', icon: 'trash', danger: true, planned: true, disabled: off }];
  }
  const BAR = [['file', 'File', fileMenu], ['view', 'View', () => [{ label: 'Toggle Sidebar', key: 'Ctrl B' }, { label: 'History', key: 'Ctrl 1' }, { label: 'Changes', key: 'Ctrl 2' }, { label: 'Worktrees', key: 'Ctrl 3' }]],
    ['repo', 'Repository', () => [{ label: 'Refresh', key: 'F5' }, { sep: 1 }, { label: 'Fetch', key: 'Ctrl Shift F' }, { label: 'Pull', key: 'Ctrl Shift L' }, { label: 'Push', key: 'Ctrl Shift P' }, { sep: 1 }, { label: 'Stash Changes', key: 'Ctrl Shift S' }, { sep: 1 }, { label: 'Switch Branch…', key: 'Ctrl Shift B' }, { label: 'Switch Worktree…', key: 'Ctrl Alt W' }, { sep: 1 }, { header: 'In a project window these act on the shown repository' }]],
    ['project', 'Project', projectMenu, true], ['window', 'Window', () => [{ label: 'New Window', key: 'Ctrl Shift N' }, { label: 'Minimise' }, { label: 'Maximise' }]], ['help', 'Help', () => [{ label: 'Keyboard Shortcuts' }, { label: 'About GitWarp' }]]];
  function addMenuBar() {
    const bar = G.h(`<div class="pj-menubar" role="menubar" aria-label="Menu bar">${BAR.map(([k, l, , pl]) => `<button class="mb" role="menuitem" aria-haspopup="menu" data-mb="${k}">${l}${pl ? '<span class="planned-tag">Planned</span>' : ''}</button>`).join('')}</div>`);
    win.prepend(bar);
    win.style.gridTemplateRows = (layout === 'tabs' && scene === 'window' ? '30px var(--bar) 30px' : '30px var(--bar)') + ' minmax(0, 1fr) var(--status)';
    const open = (b) => { bar.querySelectorAll('.mb.open').forEach((x) => x.classList.remove('open')); b.classList.add('open'); G.menu(win, null, BAR.find((x) => x[0] === b.dataset.mb)[2](), under(b)); };
    let was = null;
    document.addEventListener('mousedown', (e) => { const b = e.target.closest && e.target.closest('.pj-menubar .mb'); was = b && b.classList.contains('open') ? b : null; }, true);
    bar.addEventListener('click', (e) => { const b = e.target.closest('.mb'); if (!b) return; if (was === b) { win.querySelectorAll('.menu').forEach((m) => m.remove()); b.classList.remove('open'); was = null; } else open(b); });
    bar.addEventListener('mouseover', (e) => { const b = e.target.closest('.mb'); if (b && !b.classList.contains('open') && win.querySelector('.menu')) open(b); });
    new MutationObserver(() => { if (!win.querySelector('.menu')) bar.querySelectorAll('.mb.open').forEach((x) => x.classList.remove('open')); }).observe(G.layer(win), { childList: true });
  }
  function menusScene(state) {
    const b = win.querySelector(`.mb[data-mb=${state === 'file' ? 'file' : 'project'}]`);
    if (b) { b.classList.add('open'); G.menu(win, null, state === 'file' ? fileMenu() : projectMenu(), under(b)); }
  }

  const SAVED = [
    { name: 'web-platform', repos: 6, where: '~/work/web-platform', chg: 3, pull: 5, cur: true },
    { name: 'home-lab', repos: 3, where: '~/lab', gone: 1 },
    { name: 'client-acme', repos: 4, where: '2 locations', push: 2 }
  ];
  let closePk = null;
  function switchPicker(state) {
    if (!win || !win.isConnected || scene === 'welcome') return;
    if (closePk) closePk();
    win.querySelectorAll('.menu').forEach((m) => m.remove());
    const all = state === 'empty' ? [] : SAVED;
    let q = state === 'filter' ? 'home' : '', k = 0;
    const el = G.h('<div class="pj-pick" role="dialog" aria-label="Switch project"></div>');
    G.layer(win).appendChild(el);
    el.style.left = Math.round((win.offsetWidth - 520) / 2) + 'px'; el.style.top = Math.round(win.offsetHeight * 0.15) + 'px';
    const vis = () => { const f = q.trim().toLowerCase(); return all.filter((p) => !f || (p.name + ' ' + p.where).toLowerCase().includes(f)); };
    const right = (p) => (p.gone ? `<span class="st-gone" aria-label="${p.gone} folder missing">${ic('warn', 12)}${p.gone} folder missing</span>` : [p.chg ? `<span class="st-chg" data-tip="${plural(p.chg, 'repository')} with changes">${ic('edit', 12)}${p.chg}</span>` : '', p.pull || p.push ? `<span class="st-ab">${p.push ? '↑' + p.push : ''}${p.pull ? '↓' + p.pull : ''}</span>` : ''].join(''));
    const close = () => { el.remove(); document.removeEventListener('mousedown', out, true); document.removeEventListener('keydown', key, true); closePk = null; };
    const out = (e) => { if (!el.contains(e.target)) close(); };
    const choose = (p) => { close(); if (p.cur) toast(`${p.name} is already open in this window`, 'info'); else toast(`Opened ${p.name} in this window (not drawn in this prototype)`, 'info'); };
    const draw = () => {
      if (!all.length) { el.innerHTML = `<div class="pj-pk-empty">${ic('box', 22)}<b>No projects yet</b><span class="m">A project groups repositories that you work on together.</span><button class="btn btn-primary" data-pk="new">${ic('plus', 14)}New Project…</button></div>`; return; }
      const v = vis(); k = Math.min(k, Math.max(0, v.length - 1));
      el.innerHTML = `<div class="pj-pk-top"><label class="input-wrap">${ic('search', 14)}<input class="input" type="text" placeholder="Search projects…" aria-label="Search projects" autocomplete="off" value="${esc(q)}"></label><span class="planned-tag">Planned</span></div>
        <div class="pj-pk-list" role="listbox" aria-label="Saved projects">${v.length ? v.map((p, i) => `<div class="pj-pk-row${i === k ? ' hi' : ''}" role="option" aria-selected="${i === k}" data-i="${i}"><span class="ck">${p.cur ? ic('check', 14) : ''}</span>${ic('box', 14)}<span class="tx"><b>${esc(p.name)}</b><span class="sub">${plural(p.repos, 'repository')} · ${esc(p.where)}</span></span><span class="rt">${p.cur ? '<em class="cur">current</em>' : ''}${right(p)}</span></div>`).join('') : '<div class="pj-pk-none">No projects match</div>'}</div>
        <div class="pj-pk-foot"><button class="btn btn-ghost btn-sm" data-pk="new">${ic('plus', 14)}New Project…</button><span class="hints">↑↓ move · Enter open · Esc close</span></div>`;
      const inp = el.querySelector('input'); inp.focus(); inp.setSelectionRange(q.length, q.length);
    };
    const key = (e) => {
      if (e.key === 'Escape') { e.stopPropagation(); close(); return; }
      const v = vis(); if (!all.length) return;
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') { e.preventDefault(); if (v.length) { k = (k + (e.key === 'ArrowDown' ? 1 : v.length - 1)) % v.length; draw(); } }
      else if (e.key === 'Enter') { e.preventDefault(); if (v[k]) choose(v[k]); }
    };
    el.addEventListener('input', (e) => { if (e.target.matches('input')) { q = e.target.value; k = 0; draw(); } });
    el.addEventListener('click', (e) => { if (e.target.closest('[data-pk=new]')) { close(); newDialog('found'); return; } const r = e.target.closest('.pj-pk-row'); if (r) choose(vis()[+r.dataset.i]); });
    el.addEventListener('mousemove', (e) => { const r = e.target.closest('.pj-pk-row'); if (r && +r.dataset.i !== k) { k = +r.dataset.i; el.querySelectorAll('.pj-pk-row').forEach((x, i) => { x.classList.toggle('hi', i === k); x.setAttribute('aria-selected', i === k); }); } });
    document.addEventListener('keydown', key, true);
    setTimeout(() => { if (el.isConnected) document.addEventListener('mousedown', out, true); }, 0);
    closePk = close; draw();
  }

  /* ---------- welcome with projects ---------- */
  function buildWelcome() {
    const R = [['gitwarp', '~/develop/gitwarp', 'main', '12 min ago'], ['open-design', '~/develop/open-design', 'feat/prompt-bundle', '2 h ago'], ['zed-themes', '~/projects/zed-themes', 'main', 'yesterday'], ['dotfiles', '~/.dotfiles', 'master', '3 d ago'], ['tree-sitter-rust', '~/src/tree-sitter-rust', 'master', '2 weeks ago'], ['notes', '/mnt/data/notes', '—', '3 weeks ago']];
    win = G.h(`<div class="win pj-welcome" style="width:960px;height:740px;grid-template-rows:var(--bar) minmax(0,1fr) var(--status)">
      <header class="titlebar"><span style="display:inline-flex;gap:8px;align-items:center;font-weight:600;padding-left:4px">${G.logo(16)}GitWarp</span><span class="od-fill"></span><div class="wc"><button class="btn btn-ghost" aria-label="Minimise">${ic('min', 14)}</button><button class="btn btn-ghost" aria-label="Maximise">${ic('max', 14)}</button><button class="btn btn-ghost close" aria-label="Close">${ic('x', 12)}</button></div></header>
      <div class="wl"><aside><div class="logo">${G.logo(26)}GitWarp</div><div class="muted" style="margin-bottom:16px">A fast, keyboard-first git client.</div>
        <button class="act" data-w="open" data-tip="Open an existing repository">${ic('folder', 16)}Open repository…<span class="kbd">Ctrl+O</span></button>
        <button class="act" data-w="clone" data-tip="Clone a repository from a URL">${ic('clone', 16)}Clone repository…<span class="kbd">Ctrl+Shift+O</span></button>
        <button class="act" data-w="init" data-tip="Create a new repository">${ic('init', 16)}Init new repository…<span class="kbd">Ctrl+N</span></button>
        <button class="act" data-w="newproj" data-tip="Create a project from a folder or from repositories anywhere">${ic('box', 16)}New project…</button>
        <span class="od-fill"></span><button class="act" data-w="settings" data-tip="Open Settings">${ic('gear', 16)}Settings<span class="kbd">Ctrl+,</span></button></aside>
      <main><section class="wact-sec" id="wact" aria-label="Your activity"></section>
        <div id="pw-sec" style="display:contents"><div class="od-row"><h2 class="od-fill">Projects</h2><button class="btn btn-sm" data-w="newproj" data-tip="Create a project from a folder or from repositories anywhere">${ic('plus', 14)}New project…</button></div>
        <div class="pw-list" id="pw-proj" role="listbox" aria-label="Projects"></div></div>
        <div class="od-row" style="margin-top:4px"><h2 class="od-fill">Recent repositories</h2><label class="input-wrap" style="width:240px">${ic('search', 14)}<input class="input" id="pw-flt" placeholder="Filter recent…" aria-label="Filter recent repositories"></label></div>
        <div class="pw-list recent" id="pw-rec" role="listbox" tabindex="0" aria-label="Recent repositories"></div>
        <div class="muted" style="font-size:12px"><span id="pw-note">Projects open at the repository you used last. Recent keeps single repositories. </span><span class="kbd">Enter</span> open · <span class="kbd">Del</span> remove from list</div></main></div>
      <footer class="statusbar"><span class="sb-btn">GitWarp v0.2.1</span><span class="od-fill"></span><span class="sb-btn">${ic('git', 12)} git 2.47.1 · bundled</span></footer></div>`);
    host.appendChild(win); sh = null;
    const list = win.querySelector('#pw-proj');
    const aggHTML = (p) => { const [chg, pull, push] = p.agg; const bits = []; if (chg) bits.push(`<span class="st-chg">${ic('edit', 12)}${chg} with changes</span>`); if (pull) bits.push(`<span class="st-ab">↓${pull} to pull</span>`); if (push) bits.push(`<span class="st-ab">↑${push} to push</span>`); return bits.length ? bits.join('') : `<span class="cnt">${ic('check', 12)}All clean</span>`; };
    const draw = () => {
      // No projects: no Projects section and no note about them; New project… stays in the left column.
      win.querySelector('#pw-sec').hidden = !PROJECTS.length; win.querySelector('#pw-sec').style.display = PROJECTS.length ? 'contents' : 'none'; win.querySelector('#pw-note').hidden = !PROJECTS.length;
      list.innerHTML = PROJECTS.length ? PROJECTS.map((p) => `<div class="pw-row proj" role="option" tabindex="0" data-p="${esc(p.name)}" data-tip="Open ${esc(p.name)} at ${esc(p.last)}">${ic('box', 16)}<div style="min-width:0"><div class="n">${esc(p.name)}</div><div class="p od-truncate mono">${esc(p.where)}</div></div><span class="cnt">${p.repos} repositories</span><span class="agg">${aggHTML(p)}</span><span class="when">${esc(p.when)}</span></div>`).join('') : '';
    };
    draw();
    const rec = win.querySelector('#pw-rec'), flt = win.querySelector('#pw-flt');
    const drawRec = () => { const f = flt.value.trim().toLowerCase(); const v = R.filter((r) => !f || (r[0] + ' ' + r[1]).toLowerCase().includes(f)); rec.innerHTML = v.length ? v.map((r) => `<div class="pw-row r" role="option" tabindex="0" data-tip="${esc(r[1])}">${ic('folder', 16)}<div style="min-width:0"><div class="n">${esc(r[0])}</div><div class="p od-truncate mono">${esc(r[1])}</div></div><span class="cnt od-truncate">${r[2] === '—' ? '—' : ic('branch', 12) + ' ' + esc(r[2])}</span><span class="when">${r[3]}</span></div>`).join('') : `<div class="empty" style="min-height:0;padding:20px">${ic('folder', 22)}<b>No matches</b><span>No recent repository matches “${esc(flt.value)}”.</span></div>`; };
    drawRec(); flt.addEventListener('input', drawRec);
    const A = G.activity, act = A.body({ data: A.DATA.repo.me, compact: true, label: 'Your commit activity, all recent repositories, last 12 months' });
    const wact = win.querySelector('#wact');
    wact.innerHTML = `<div class="wact-head"><h2>Your activity</h2>${act.head || ''}<span class="od-fill"></span><span class="seg sm" role="group" aria-label="Activity scope"><button aria-pressed="true">All recent</button><button aria-pressed="false" disabled style="opacity:.45">Selected</button></span></div><div class="wact"><div class="heat-scroll">${act.html}</div><div class="wact-foot"><span class="heat-total">By <span class="mono">${esc(A.ME)}</span> · 6 repositories</span><span class="od-fill"></span>${A.legendHTML(act.ranges || [])}</div></div>`;
    const openP = (name) => { const p = PROJECTS.find((x) => x.name === name); if (!p) return; if (name === PROJ.name) { scene = 'window'; sub = ''; cur = 'api'; render(); toast(`Opened ${name} at ${cur}`, 'info'); } else toast(`Opened ${name} at ${p.last} (not drawn in this prototype)`, 'info'); };
    win.addEventListener('click', (e) => {
      const w = e.target.closest('[data-w]');
      if (w) { const k = w.dataset.w; if (k === 'newproj') { scene = 'new'; sub = 'found'; render(); } else if (k === 'open') D.openIn('open', win); else if (k === 'clone') D.openIn('clone', win); else if (k === 'init') D.openIn('init', win); else toast('Settings open here', 'info'); return; }
      const p = e.target.closest('.pw-row.proj'); if (p) openP(p.dataset.p);
    });
    win.addEventListener('keydown', (e) => { if (e.key === 'Enter') { const p = e.target.closest('.pw-row.proj'); if (p) openP(p.dataset.p); } });
    win.addEventListener('contextmenu', (e) => {
      const p = e.target.closest('.pw-row.proj'); if (!p) return;
      const name = p.dataset.p;
      G.menu(win, e, [{ label: 'Open', icon: 'box', onClick: () => openP(name) }, { label: 'Rename…', icon: 'edit', onClick: () => renameDialog(name, draw) }, { sep: 1 }, { label: 'Remove…', icon: 'trash', danger: true, onClick: () => removeProjectDialog(name, () => { PROJECTS = PROJECTS.filter((x) => x.name !== name); draw(); }) }]);
    });
  }

  render();
})();
