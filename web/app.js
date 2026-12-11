'use strict';
/* Intentionally ephemeral: never use cookies, localStorage or sessionStorage for tokens. */
let adminToken = null;
let jobs = [];
let runs = [];
let serviceStatus = null;
let activeTab = 'dashboard';
let jobViewMode = 'folders';
let jobSortBy = 'name-asc';
const collapsedGroups = new Set();
let renderedFolderKeys = [];
let draggingJobId = null;
let toastTimer = null;
const $ = id => document.getElementById(id);
const fmt = timestamp => timestamp ? new Date(timestamp).toLocaleString() : 'Never';
const ago = timestamp => {
  if (!timestamp) return 'Never';
  const s = Math.max(0, Math.round((Date.now() - timestamp) / 1000));
  if (s < 60) return `${s}s ago`;
  if (s < 3600) return `${Math.floor(s / 60)}m ago`;
  if (s < 86400) return `${Math.floor(s / 3600)}h ago`;
  return `${Math.floor(s / 86400)}d ago`;
};
function showToast(message, error = false) {
  const toast = $('toast'); toast.textContent = message;
  toast.className = error ? 'toast visible error' : 'toast visible';
  clearTimeout(toastTimer); toastTimer = setTimeout(() => { toast.className = 'toast'; }, 5200);
}
function logoutLocal() {
  adminToken = null;
  jobs = []; runs = []; serviceStatus = null;
  collapsedGroups.clear();
  renderedFolderKeys = [];
  draggingJobId = null;
  $('appShell').classList.add('hidden');
  $('authScreen').classList.remove('hidden');
  $('loginToken').value = '';
}
async function request(path, options = {}) {
  const headers = { Authorization: `Bearer ${adminToken}`, ...options.headers };
  if (options.body !== undefined) headers['Content-Type'] = 'application/json';
  let response;
  try { response = await fetch(`/api${path}`, { method: options.method || 'GET', headers,
    body: options.body !== undefined ? JSON.stringify(options.body) : undefined, cache: 'no-store' }); }
  catch (error) { throw new Error(`Cannot connect to daemon: ${error.message}`); }
  if (response.status === 401) { logoutLocal(); throw new Error('Your admin token has expired or was replaced. Obtain a new token from the CLI.'); }
  const data = await response.json().catch(() => ({}));
  if (!response.ok) throw new Error(data.error || `${response.status} ${response.statusText}`);
  return data;
}
async function login() {
  const token = $('loginToken').value.trim();
  if (!token) return showToast('Enter a token from mvnxcron admin token.', true);
  adminToken = token; $('loginToken').value = '';
  try {
    await request('/status');
    $('authScreen').classList.add('hidden'); $('appShell').classList.remove('hidden');
    await refreshAll();
  } catch (error) { if (adminToken) logoutLocal(); showToast(error.message, true); }
}
async function refreshAll() {
  if (!adminToken) return;
  try {
    const [status, newJobs, newRuns] = await Promise.all([request('/status'), request('/jobs'), request('/runs?limit=200')]);
    serviceStatus = status; jobs = newJobs; runs = newRuns;
    drawDashboard(); drawJobs(); drawRuns();
  } catch (error) { showToast(error.message, true); }
}
function el(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}
function button(text, fn, className = 'action-btn') {
  const b = el('button', className, text); b.type = 'button'; b.addEventListener('click', fn); return b;
}
function runRow(run) {
  const wrap = el('div', 'run-item');
  wrap.append(el('div', 'run-avatar', run.trigger === 'manual' ? '▶' : '◷'));
  const mid = el('div', 'run-main'); mid.append(el('strong', '', run.job_name), el('small', '', `${ago(run.started_at_ms)} · ${run.trigger} · ${run.attempts} attempt(s)`));
  wrap.append(mid, el('span', `badge-status ${classStatus(run.status)}`, run.status)); return wrap;
}
function classStatus(status) { return ['success', 'failed', 'running', 'interrupted'].includes(status) ? status : 'interrupted'; }
function drawDashboard() {
  if (!serviceStatus) return;
  $('statTotal').textContent = serviceStatus.jobs;
  $('statActive').textContent = serviceStatus.enabled;
  $('statRunning').textContent = serviceStatus.running_jobs;
  $('statRevision').textContent = serviceStatus.local_revision;
  $('navJobCount').textContent = serviceStatus.jobs;
  $('dashRemote').textContent = serviceStatus.remote_configured ? 'Configured' : 'Not configured';
  $('dashSyncAt').textContent = fmt(serviceStatus.sync.last_success_ms);
  $('dashUpdated').textContent = fmt(serviceStatus.remote_updated_at_ms);
  $('dashSyncError').textContent = serviceStatus.sync.last_error || '';
  $('recentRuns').replaceChildren();
  if (!runs.length) $('recentRuns').append(el('div', 'empty', 'No executions yet. Add a job to get started.'));
  else runs.slice(0, 6).forEach(r => $('recentRuns').append(runRow(r)));
}
function jobGroup(job) {
  return (job?.group || '').trim();
}
function existingGroups() {
  const seen = new Set();
  jobs.forEach(j => {
    const g = jobGroup(j);
    if (g) seen.add(g);
  });
  return Array.from(seen).sort((a, b) => a.localeCompare(b, undefined, { sensitivity: 'base', numeric: true }));
}
function compareName(a, b) {
  return (a.name || '').localeCompare(b.name || '', undefined, { sensitivity: 'base', numeric: true });
}
function compareJobs(a, b) {
  switch (jobSortBy) {
    case 'name-desc':
      return compareName(b, a);
    case 'status':
      if (a.enabled !== b.enabled) return a.enabled ? -1 : 1;
      return compareName(a, b);
    case 'updated': {
      const diff = (b.updated_at_ms || 0) - (a.updated_at_ms || 0);
      return diff !== 0 ? diff : compareName(a, b);
    }
    case 'cron': {
      const cmp = (a.cron || '').localeCompare(b.cron || '');
      return cmp !== 0 ? cmp : compareName(a, b);
    }
    case 'kind': {
      const cmp = (a.task?.kind || '').localeCompare(b.task?.kind || '');
      return cmp !== 0 ? cmp : compareName(a, b);
    }
    case 'name-asc':
    default:
      return compareName(a, b);
  }
}
function folderIcon() {
  const ns = 'http://www.w3.org/2000/svg';
  const svg = document.createElementNS(ns, 'svg');
  svg.setAttribute('class', 'folder-svg');
  svg.setAttribute('viewBox', '0 0 24 24');
  svg.setAttribute('aria-hidden', 'true');
  const path = document.createElementNS(ns, 'path');
  path.setAttribute('d', 'M3 6a2 2 0 0 1 2-2h4.2l2 2H19a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V6z');
  svg.append(path);
  return svg;
}
async function moveJobToGroup(job, targetGroup) {
  if (!job || jobGroup(job) === targetGroup) return;
  try {
    await request(`/jobs/${encodeURIComponent(job.id)}`, { method: 'PUT', body: { ...job, group: targetGroup } });
    await refreshAll();
    showToast(targetGroup ? `Moved "${job.name}" to "${targetGroup}".` : `Removed "${job.name}" from folder.`);
  } catch (error) {
    showToast(error.message, true);
  }
}
function buildJobRow(job, { showGroupBadge = false, draggable = false } = {}) {
  const row = el('div', draggable ? 'job-row draggable' : 'job-row');
  if (draggable) {
    row.draggable = true;
    row.addEventListener('dragstart', e => {
      if (e.target.closest('button, input, select, textarea')) {
        e.preventDefault();
        return;
      }
      draggingJobId = job.id;
      if (e.dataTransfer) {
        e.dataTransfer.setData('text/plain', job.id);
        e.dataTransfer.effectAllowed = 'move';
      }
      row.classList.add('dragging');
    });
    row.addEventListener('dragend', () => {
      draggingJobId = null;
      row.classList.remove('dragging');
      document.querySelectorAll('.job-folder.drag-over').forEach(node => node.classList.remove('drag-over'));
    });
  }
  row.append(el('div', 'job-icon', job.task.kind === 'http' ? '◎' : job.task.kind === 'exec' ? '▣' : '⌘'));
  const desc = el('div', 'job-name');
  const group = jobGroup(job);
  if (showGroupBadge && group) {
    const titleLine = el('div', 'job-title-line');
    titleLine.append(el('strong', '', job.name), el('span', 'job-group-badge', group));
    desc.append(titleLine);
  } else {
    desc.append(el('strong', '', job.name));
  }
  desc.append(el('small', '', `${job.task.kind.toUpperCase()} · ${job.catch_up ? 'Catch-up on' : 'Catch-up off'} · ${job.retries} retries`));
  row.append(desc);
  const cron = el('div', 'job-cron'); cron.append(el('code', '', job.cron), el('small', '', job.timezone)); row.append(cron);
  const toggle = el('input', 'toggle'); toggle.type = 'checkbox'; toggle.checked = job.enabled; toggle.setAttribute('aria-label', `Enable ${job.name}`);
  toggle.addEventListener('change', async () => {
    try { await request(`/jobs/${encodeURIComponent(job.id)}/toggle`, {method:'POST', body:{enabled:toggle.checked}}); await refreshAll(); showToast('Job updated.'); }
    catch (error) { toggle.checked = !toggle.checked; showToast(error.message, true); }
  }); row.append(toggle);
  const actions = el('div', 'job-actions');
  actions.append(button('Run now', async () => { try { await request(`/jobs/${encodeURIComponent(job.id)}/run`,{method:'POST'}); showToast('Manual run queued.'); setTimeout(refreshAll, 1400); } catch (error) { showToast(error.message, true); } }));
  actions.append(button('Edit', () => openEditor(job)));
  actions.append(button('Delete', async () => {
    if (!confirm(`Delete "${job.name}"? Execution history is retained locally.`)) return;
    try { await request(`/jobs/${encodeURIComponent(job.id)}`,{method:'DELETE'}); showToast('Job deleted.'); await refreshAll(); }
    catch (error) { showToast(error.message, true); }
  }, 'action-btn delete'));
  row.append(actions);
  return row;
}
function drawJobs() {
  const query = $('jobSearch').value.trim().toLowerCase();
  const target = $('jobList'); target.replaceChildren();
  const filtered = jobs.filter(job => (`${job.name} ${jobGroup(job)} ${job.cron} ${job.task.kind}`).toLowerCase().includes(query));
  const groups = existingGroups();
  const groupText = groups.length > 0 ? ` · ${groups.length} ${groups.length === 1 ? 'group' : 'groups'}` : '';
  $('jobSubtitle').textContent = `${jobs.length} configured · ${jobs.filter(j => j.enabled).length} active${groupText}`;
  $('viewFolders').classList.toggle('active', jobViewMode === 'folders');
  $('viewFolders').setAttribute('aria-pressed', String(jobViewMode === 'folders'));
  $('viewList').classList.toggle('active', jobViewMode === 'list');
  $('viewList').setAttribute('aria-pressed', String(jobViewMode === 'list'));
  const toggleAllBtn = $('toggleAllFolders');
  const hasAnyGroup = filtered.some(j => jobGroup(j).length > 0);
  const useFolders = jobViewMode === 'folders' && hasAnyGroup;
  if (!filtered.length) {
    renderedFolderKeys = [];
    toggleAllBtn.classList.add('hidden');
    target.append(el('div', 'empty', query ? 'No matching jobs.' : 'No jobs yet. Create your first automation.'));
    return;
  }
  if (!useFolders) {
    renderedFolderKeys = [];
    toggleAllBtn.classList.add('hidden');
    filtered.slice().sort(compareJobs).forEach(job => {
      target.append(buildJobRow(job, { showGroupBadge: true, draggable: false }));
    });
    return;
  }
  const grouped = new Map();
  filtered.forEach(job => {
    const key = jobGroup(job);
    if (!grouped.has(key)) grouped.set(key, []);
    grouped.get(key).push(job);
  });
  const namedKeys = Array.from(grouped.keys())
    .filter(k => k !== '')
    .sort((a, b) => a.localeCompare(b, undefined, { sensitivity: 'base', numeric: true }));
  if (jobSortBy === 'name-desc') namedKeys.reverse();
  const orderedKeys = grouped.has('') ? [...namedKeys, ''] : namedKeys;
  renderedFolderKeys = orderedKeys;
  if (query) {
    toggleAllBtn.classList.add('hidden');
  } else {
    toggleAllBtn.classList.remove('hidden');
    const allCollapsed = orderedKeys.every(k => collapsedGroups.has(k));
    toggleAllBtn.textContent = allCollapsed ? 'Expand all' : 'Collapse all';
  }
  orderedKeys.forEach(groupKey => {
    const groupJobs = grouped.get(groupKey).slice().sort(compareJobs);
    const isUngrouped = groupKey === '';
    const isCollapsed = !query && collapsedGroups.has(groupKey);
    const folder = el('section', 'job-folder');
    if (isUngrouped) folder.classList.add('ungrouped');
    if (isCollapsed) folder.classList.add('collapsed');
    folder.addEventListener('dragover', e => {
      const id = draggingJobId || e.dataTransfer?.getData('text/plain');
      const draggedJob = jobs.find(j => j.id === id);
      if (!draggedJob || jobGroup(draggedJob) === groupKey) return;
      e.preventDefault();
      if (e.dataTransfer) e.dataTransfer.dropEffect = 'move';
      folder.classList.add('drag-over');
    });
    folder.addEventListener('dragleave', e => {
      if (!e.relatedTarget || !folder.contains(e.relatedTarget)) {
        folder.classList.remove('drag-over');
      }
    });
    folder.addEventListener('drop', async e => {
      folder.classList.remove('drag-over');
      const id = draggingJobId || e.dataTransfer?.getData('text/plain');
      const draggedJob = jobs.find(j => j.id === id);
      if (!draggedJob || jobGroup(draggedJob) === groupKey) return;
      e.preventDefault();
      await moveJobToGroup(draggedJob, groupKey);
    });
    const header = el('div', 'folder-header');
    const toggleBtn = el('button', 'folder-toggle');
    toggleBtn.type = 'button';
    toggleBtn.setAttribute('aria-expanded', String(!isCollapsed));
    const activeCount = groupJobs.filter(j => j.enabled).length;
    toggleBtn.append(
      el('span', 'folder-chevron', isCollapsed ? '▸' : '▾'),
      folderIcon(),
      el('span', 'folder-name', isUngrouped ? 'Ungrouped' : groupKey),
      el('span', 'folder-meta', `${groupJobs.length} ${groupJobs.length === 1 ? 'job' : 'jobs'} · ${activeCount} active`)
    );
    toggleBtn.addEventListener('click', () => {
      if (collapsedGroups.has(groupKey)) collapsedGroups.delete(groupKey);
      else collapsedGroups.add(groupKey);
      drawJobs();
    });
    header.append(toggleBtn);
    if (!isUngrouped) {
      const folderActions = el('div', 'folder-actions');
      folderActions.append(button('＋ Add', () => openEditor(null, groupKey), 'action-btn folder-add'));
      header.append(folderActions);
    }
    folder.append(header);
    if (!isCollapsed) {
      const body = el('div', 'folder-body');
      groupJobs.forEach(job => {
        body.append(buildJobRow(job, { showGroupBadge: false, draggable: true }));
      });
      folder.append(body);
    }
    target.append(folder);
  });
}
function drawRuns() {
  const target = $('activityList'); target.replaceChildren();
  $('activityClear').disabled = !runs.some(r => r.status !== 'running');
  if (!runs.length) { target.append(el('div', 'empty', 'Your execution history will appear here.')); return; }
  runs.forEach(run => {
    const row = el('div', 'activity-entry');
    const head = el('div', 'activity-head');
    const right = el('div', 'activity-head-right');
    right.append(el('span', `badge-status ${classStatus(run.status)}`, run.status));
    if (run.status !== 'running') {
      right.append(button('Delete', async () => {
        if (!confirm(`Delete execution entry for "${run.job_name}"?`)) return;
        try {
          await request(`/runs/${encodeURIComponent(run.id)}`, { method: 'DELETE' });
          showToast('Execution entry deleted.');
          await refreshAll();
        } catch (error) { showToast(error.message, true); }
      }, 'action-btn delete'));
    }
    head.append(el('strong', '', run.job_name), right); row.append(head);
    row.append(el('div','activity-meta',`${fmt(run.started_at_ms)} · ${run.trigger} · ${run.attempts} attempt(s) · ${run.duration_ms === null ? '—' : `${run.duration_ms}ms`}`));
    row.append(el('pre', 'activity-message', run.message || 'Execution in progress…'));
    target.append(row);
  });
}
function navigate(tab) {
  activeTab = tab;
  document.querySelectorAll('.tab-panel').forEach(p => p.classList.add('hidden'));
  $(`tab-${tab}`).classList.remove('hidden');
  document.querySelectorAll('.nav-btn').forEach(b => b.classList.toggle('active', b.dataset.tab === tab));
  $('topbarSection').textContent = ({dashboard:'Overview',jobs:'Jobs',activity:'Activity',settings:'Settings'})[tab];
  if (tab === 'activity') refreshAll();
}
function openEditor(job = null, defaultGroup = '') {
  $('editorTitle').textContent = job ? 'Edit automation' : 'New automation';
  $('jobForm').reset();
  const suggestions = $('groupSuggestions');
  suggestions.replaceChildren();
  existingGroups().forEach(group => {
    const opt = document.createElement('option');
    opt.value = group;
    suggestions.append(opt);
  });
  $('editId').value = job?.id || '';
  $('editName').value = job?.name || '';
  $('editGroup').value = job ? jobGroup(job) : defaultGroup;
  $('editCron').value = job?.cron || '0 5 * * *';
  $('editTimezone').value = job?.timezone || Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC';
  $('editRetries').value = job?.retries ?? 1;
  $('editTimeout').value = job?.timeout_secs ?? 60;
  $('editEnabled').checked = job?.enabled ?? true;
  $('editCatchUp').checked = job?.catch_up ?? false;
  $('editKind').value = job?.task?.kind || 'shell';
  $('editScript').value = job?.task?.script || '';
  $('editMethod').value = job?.task?.method || 'GET';
  $('editUrl').value = job?.task?.url || '';
  $('editHeaders').value = JSON.stringify(job?.task?.headers || {},null,2);
  $('editBody').value = job?.task?.body || '';
  $('editProgram').value = job?.task?.program || '';
  $('editArgs').value = JSON.stringify(job?.task?.args || [],null,2);
  switchTaskKind(); $('editorBackdrop').classList.remove('hidden'); $('editName').focus();
}
function closeEditor() { $('editorBackdrop').classList.add('hidden'); }
function switchTaskKind() {
  const kind = $('editKind').value;
  $('taskShell').classList.toggle('hidden', kind !== 'shell');
  $('taskHttp').classList.toggle('hidden', kind !== 'http');
  $('taskExec').classList.toggle('hidden', kind !== 'exec');
}
async function saveEditor(event) {
  event.preventDefault();
  const saveButton = $('saveEditor'); saveButton.disabled = true;
  try {
    const kind = $('editKind').value;
    let headers = {}, args = [];
    if (kind === 'http') { headers = JSON.parse($('editHeaders').value || '{}'); if (!headers || Array.isArray(headers) || typeof headers !== 'object') throw new Error('Headers must be a JSON object.'); }
    if (kind === 'exec') { args = JSON.parse($('editArgs').value || '[]'); if (!Array.isArray(args) || args.some(x => typeof x !== 'string')) throw new Error('Arguments must be a JSON array of strings.'); }
    const payload = {
      id:$('editId').value || '', name:$('editName').value.trim(), group:$('editGroup').value.trim(), cron:$('editCron').value.trim(), timezone:$('editTimezone').value.trim(),
      enabled:$('editEnabled').checked, catch_up:$('editCatchUp').checked, retries:Number($('editRetries').value),
      timeout_secs:Number($('editTimeout').value), created_at_ms:0, updated_at_ms:0,
      task:{kind,script:$('editScript').value,url:$('editUrl').value,method:$('editMethod').value,headers,body:$('editBody').value,program:$('editProgram').value,args}
    };
    const id = $('editId').value;
    await request(id ? `/jobs/${encodeURIComponent(id)}` : '/jobs', {method:id ? 'PUT' : 'POST',body:payload});
    closeEditor(); showToast(id ? 'Automation updated.' : 'Automation created.'); await refreshAll();
  } catch (error) { showToast(error.message,true); }
  finally { saveButton.disabled = false; }
}
async function syncNow() {
  try { await request('/sync',{method:'POST'}); await refreshAll(); showToast('Remote configuration synced to local SQLite.'); }
  catch (error) { showToast(error.message,true); }
}
async function downloadBackup() {
  try {
    const manifest = await request('/backup');
    const data = new Blob([JSON.stringify(manifest,null,2)],{type:'application/json'});
    const uri = URL.createObjectURL(data); const a = document.createElement('a'); a.href = uri;
    a.download = `mvnxcron-backup-${new Date().toISOString().slice(0,10)}.json`; a.click(); URL.revokeObjectURL(uri);
    showToast('Backup downloaded.');
  } catch (error) { showToast(error.message,true); }
}
async function uploadBackup(event) {
  const file = event.target.files?.[0]; if (!file) return;
  try {
    const data = JSON.parse(await file.text());
    if (!Array.isArray(data.jobs) || data.schema_version !== 1) throw new Error('Not a valid mvnxcron backup.');
    if (!confirm(`Replace remote job configuration with ${data.jobs.length} job(s) from this backup?`)) return;
    await request('/restore',{method:'POST',body:data}); await refreshAll(); showToast('Configuration restored successfully.');
  } catch (error) { showToast(error.message,true); }
  finally { event.target.value = ''; }
}
async function clearHistory() {
  if (!confirm('Clear all finished execution history from local SQLite? Active running jobs are kept.')) return;
  const clearBtn = $('activityClear');
  clearBtn.disabled = true;
  try {
    const res = await request('/runs', { method: 'DELETE' });
    await refreshAll();
    showToast(`Cleared ${res.deleted ?? 0} execution history entry(s).`);
  } catch (error) {
    showToast(error.message, true);
    drawRuns();
  }
}
async function logoutRemote() {
  try { await request('/logout',{method:'POST'}); }
  catch (_) { /* Best effort: local token always dropped. */ }
  logoutLocal(); showToast('Admin token revoked.');
}
function bind() {
  $('loginButton').addEventListener('click',login);
  $('loginToken').addEventListener('keydown',e => { if (e.key === 'Enter') login(); });
  $('copyCommand').addEventListener('click',async () => { try { await navigator.clipboard.writeText('mvnxcron admin token'); showToast('Command copied.'); } catch (_) { showToast('Copy unavailable; select the command manually.',true); } });
  document.querySelectorAll('.nav-btn').forEach(b => b.addEventListener('click',() => navigate(b.dataset.tab)));
  document.querySelectorAll('[data-goto]').forEach(b => b.addEventListener('click',() => navigate(b.dataset.goto)));
  ['dashboardAdd','jobsAdd'].forEach(id => $(id).addEventListener('click',() => openEditor()));
  ['refreshButton','activityRefresh'].forEach(id => $(id).addEventListener('click',refreshAll));
  $('activityClear').addEventListener('click',clearHistory);
  ['dashboardSync','settingsSync'].forEach(id => $(id).addEventListener('click',syncNow));
  ['sidebarLogout','settingsLogout'].forEach(id => $(id).addEventListener('click',logoutRemote));
  $('jobSearch').addEventListener('input',drawJobs);
  $('jobSort').addEventListener('change',e => { jobSortBy = e.target.value; drawJobs(); });
  $('viewFolders').addEventListener('click',() => { jobViewMode = 'folders'; drawJobs(); });
  $('viewList').addEventListener('click',() => { jobViewMode = 'list'; drawJobs(); });
  $('toggleAllFolders').addEventListener('click',() => {
    if (!renderedFolderKeys.length) return;
    const allCollapsed = renderedFolderKeys.every(k => collapsedGroups.has(k));
    if (allCollapsed) renderedFolderKeys.forEach(k => collapsedGroups.delete(k));
    else renderedFolderKeys.forEach(k => collapsedGroups.add(k));
    drawJobs();
  });
  $('closeEditor').addEventListener('click',closeEditor);
  $('cancelEditor').addEventListener('click',closeEditor);
  $('editorBackdrop').addEventListener('click',e => { if (e.target === $('editorBackdrop')) closeEditor(); });
  document.addEventListener('keydown',e => { if (e.key === 'Escape') closeEditor(); });
  $('editKind').addEventListener('change',switchTaskKind);
  $('jobForm').addEventListener('submit',saveEditor);
  $('downloadBackup').addEventListener('click',downloadBackup);
  $('uploadBackup').addEventListener('change',uploadBackup);
}
bind();
