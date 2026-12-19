import { confirmDialog } from './vendor/the-mechanics/the-mechanics.js';
const $ = selector => document.querySelector(selector);
const element = (tag, text, cls = '') => {
  const el = document.createElement(tag);
  el.textContent = text ?? '—';
  el.className = cls;
  return el;
};
const settings = $('#settings');
const showTests = $('#show-tests');
const testsKey = 'agent-angel-show-tests';
try { showTests.checked = localStorage.getItem(testsKey)==='true'; } catch {}
showTests.onchange = () => {
  try { localStorage.setItem(testsKey,String(showTests.checked)); } catch {}
  if (!showTests.checked && snapshot) {
    snapshot.runs = snapshot.runs.filter(run=>!run.is_test);
    snapshot.wakes = snapshot.wakes.filter(wake=>!wake.is_test);
    draw(snapshot);
  }
  refresh();
};
const zonePicker = $('#time-zone');
const browserZone = Intl.DateTimeFormat().resolvedOptions().timeZone;
const zones = new Set(['Europe/Warsaw', ...(Intl.supportedValuesOf?.('timeZone') ?? [])]);
const zoneKey = 'agent-angel-time-zone';
zonePicker.add(new Option('UTC','UTC'));
zonePicker.add(new Option('Browser time zone ('+browserZone+')','local'));
for (const zone of [...zones].sort()) zonePicker.add(new Option(zone,zone));
try {
  const saved = localStorage.getItem(zoneKey);
  if (saved==='local' || zones.has(saved)) zonePicker.value = saved;
} catch {}

let dateTime, clock, lastUpdated;
function setZone() {
  const timeZone = zonePicker.value==='local' ? browserZone : zonePicker.value;
  dateTime = new Intl.DateTimeFormat('en-GB',{timeZone,dateStyle:'short',timeStyle:'medium'});
  clock = new Intl.DateTimeFormat('en-GB',{timeZone,hour:'2-digit',minute:'2-digit'});
}
setZone();
const date = seconds => seconds ? dateTime.format(seconds*1000) : '—';
for (const button of document.querySelectorAll('[data-settings]')) {
  button.onclick = () => settings.showModal();
}
settings.onclick = event => {
  if (event.target===settings) settings.close();
};
zonePicker.onchange = () => {
  setZone();
  try { localStorage.setItem(zoneKey,zonePicker.value); } catch {}
  if (snapshot) draw(snapshot);
};
const columns = {
  nodes: {hostname:'Node',status:'Status',last_seen_at:'Last seen',capabilities:'Capabilities',id:'Node ID'},
  runs: {hostname:'Node',is_test:'Type',state:'State',started_at:'Start',finished_at:'Finished',exit_code:'Exit code',fail_reason:'Failure reason',wake_state:'Wake',run_id:'Run ID',session_id:'Session',account_id:'Account'},
  wakes: {account_id:'Account',is_test:'Run type',state:'State',event_type:'Event',attempts:'Attempts',next_attempt_at:'Next attempt',last_error:'Last error',run_id:'Run ID',id:'Wake ID'}
};
let view = 'nodes', snapshot, timer, refreshing = false;
function setText(el, value) {
  if (el.textContent !== String(value)) el.textContent = value;
}
function setStatus(state, message) {
  if ($('#status').className !== state) $('#status').className = state;
  setText($('#status'), message);
}
const labels = {dashboard:'Dashboard',nodes:'Nodes',runs:'Runs',wakes:'Wakes'};
const keyOf = row => row.id ?? row.run_id;
const display = (row,key) => key==='is_test' ? (row.is_test ? 'TEST' : 'Standard')
  : key.endsWith('_at') ? date(row[key])
  : Array.isArray(row[key]) ? row[key].join(', ') : row[key] ?? '—';
const tone = state => ['FAILED','HUNG','REVOKED'].includes(state) ? 'bad'
  : ['APPROVED','RUNNING','DONE','ACKED'].includes(state) ? 'good' : 'wait';

function recent(runs) {
  const body = $('tbody');
  const latest = runs.slice(0,5);
  latest.forEach((run,i) => {
    const row = body.rows[i] || body.insertRow();
    ['hostname','is_test','state','started_at','finished_at','exit_code','run_id'].forEach((key,j)=>{
      const cell = row.cells[j] || row.insertCell();
      setText(cell,display(run,key));
      const cls = key==='state' ? tone(run.state) : key==='is_test' && run.is_test ? 'test-tag' : '';
      if (cell.className!==cls) cell.className=cls;
    });
  });
  while (body.rows.length>latest.length) body.deleteRow(-1);
  $('#info').hidden = !!latest.length;
  setText($('#info'),'No runs yet');
}

let selected, approvalPending = false;
function showDetails(record) {
  const detail = $('#detail');
  detail.hidden = !record;
  if (!record) return;
  const fields = detail.querySelector('dl');
  if (detail.dataset.view !== view) {
    detail.dataset.view = view;
    fields.replaceChildren();
    for (const label of Object.values(columns[view])) {
      fields.append(element('dt',label,'tm-label'),element('dd',''));
    }
  }
  Object.keys(columns[view]).forEach((key,i)=>setText(fields.children[2*i+1],display(record,key)));
  const actions = $('#actions');
  if (view!=='nodes' || record.status!=='PENDING') {
    actions.firstChild?.remove();
  } else if (!actions.firstChild) {
    const button = element('button','Approve node','tm-btn tm-btn--primary');
    button.onclick = approve;
    actions.append(button);
  }
}
async function approve() {
  const node = snapshot.nodes.find(n=>n.id===selected);
  if (approvalPending || view!=='nodes' || node?.status!=='PENDING') return;
  approvalPending = true;
  try {
    const ok = await confirmDialog({title:'Approve this node?',body:node.hostname+' · '+node.id,
      confirm:'Approve',cancel:'Cancel'});
    if (!ok || view!=='nodes' || node.id!==selected ||
        !snapshot.nodes.some(n=>n.id===node.id && n.status==='PENDING')) return;
    const response = await fetch('/api/v1/nodes/'+encodeURIComponent(node.id)+'/approve',{
      method:'POST',headers:{'Content-Type':'application/json'},body:'{}',signal:AbortSignal.timeout(8000)
    });
    if (!response.ok || (await response.json()).changed!==1) throw Error();
    if (view==='nodes' && selected===node.id) {
      $('#actions').replaceChildren();
      setText($('#message'),'Node approved.');
    }
    await refresh();
  } catch {
    if (view==='nodes' && selected===node.id) setText($('#message'),'Could not confirm approval. Check the node status.');
  } finally { approvalPending=false; }
}
function makeCard(id) {
  const card = element('article','','tm-panel');
  card.dataset.id = id;
  const head = element('div','','tm-panel__head');
  const tags = element('div','','row');
  tags.append(element('span','TEST','test-tag'),element('span','','state'));
  head.append(element('h2','','tm-panel__title'),tags);
  const body = element('div','','tm-panel__body');
  const button = element('button','Details','tm-btn tm-btn--sm tm-btn--ghost');
  button.onclick = () => {
    selected = id;
    setText($('#message'),'');
    drawList();
    if (matchMedia('(max-width:899px)').matches) $('#detail').scrollIntoView();
  };
  body.append(element('p',''),button);
  card.append(head,body);
  return card;
}
function drawList() {
  if (view==='dashboard') return;
  const query = $('#search').value.toLowerCase().trim();
  const records = (snapshot?.[view] ?? []).filter(row=>!query ||
    Object.keys(columns[view]).some(k=>String(display(row,k)).toLowerCase().includes(query)));
  const list = $('#list');
  const existing = new Map(Array.from(list.children,card=>[card.dataset.id,card]));
  const current = records.find(r=>keyOf(r)===selected) ?? records[0];
  if (selected!==(current && keyOf(current))) setText($('#message'),'');
  selected = current && keyOf(current);
  records.forEach((record,i)=>{
    const id = keyOf(record);
    const card = existing.get(id) ?? makeCard(id);
    existing.delete(id);
    if (list.children[i]!==card) list.insertBefore(card,list.children[i] ?? null);
    const state = record.state ?? record.status;
    const testTag = card.querySelector('.test-tag');
    if (testTag.hidden === !!record.is_test) testTag.hidden = !record.is_test;
    const badge = card.querySelector('.state');
    const cls = 'state '+tone(state);
    if (badge.className!==cls) badge.className = cls;
    setText(badge,state);
    setText(card.querySelector('h2'),view==='nodes' ? record.hostname :
      view==='runs' ? record.hostname+' · '+id.slice(0,8) : (record.account_id ?? '—')+' · '+id.slice(0,8));
    setText(card.querySelector('p'),view==='nodes' ? 'Last seen · '+date(record.last_seen_at) :
      view==='runs' ? 'Start · '+date(record.started_at)+' · '+(record.fail_reason ?? record.session_id) :
      (record.last_error || record.event_type || '—')+' · Attempts: '+record.attempts);
    const active = String(id===selected);
    if (card.getAttribute('aria-current')!==active) card.setAttribute('aria-current',active);
  });
  for (const card of existing.values()) card.remove();
  setText($('#empty'),records.length ? '' : !snapshot ? 'No data' : query ? 'No matching records' : 'No records yet');
  showDetails(current);
}
function navigate() {
  const name = location.hash.slice(1);
  view = Object.hasOwn(labels,name) ? name : 'dashboard';
  selected = undefined;
  $('#actions').replaceChildren();
  $('#list').replaceChildren();
  $('#search').value = '';
  setText($('#message'),'');
  setText($('h1'),labels[view]);
  document.title = 'Agent Angel · '+labels[view];
  for (const link of document.querySelectorAll('.tm-nav__item')) {
    if (link.hash==='#'+view) link.setAttribute('aria-current','page');
    else link.removeAttribute('aria-current');
  }
  $('#dashboard').hidden = view!=='dashboard';
  $('#filter').hidden = $('#workspace').hidden = view==='dashboard';
  if (snapshot) draw(snapshot);
  window.scrollTo(0,0);
}
function drawChart(runs,now) {
  const start = now - 86400;
  const bins = Array.from({length:24}, () => [0,0,0]);
  for (const r of runs) {
    const bin = bins[Math.floor((r.finished_at-start)/3600)];
    if (bin) bin[r.state==='DONE' ? 0 : r.state==='STOPPED' ? 2 : 1]++;
  }
  const max = Math.max(...bins.map(([a,b,c]) => a+b+c));
  const chart = $('#chart');

  bins.forEach((counts,i) => {
    let hour = chart.children[i];
    if (!hour) {
      hour = element('div','','hour');
      hour.tabIndex = 0;
      const stack = element('div','','stack');
      for (const tone of ['good','bad','']) stack.append(element('i','',tone));
      hour.append(stack,element('span',''));
      chart.append(hour);
    }
    const label = clock.format((start+i*3600)*1000);
    const tip = label+' · Completed: '+counts[0]+' · Failed or hung: '+counts[1]+' · Stopped: '+counts[2];
    if (hour.dataset.tmTip !== tip) {
      hour.dataset.tmTip = tip;
      hour.setAttribute('aria-label',tip);
    }
    counts.forEach((n,j) => {
      const bar = hour.firstChild.children[j];
      const height = (100*n/(max||1)).toFixed(3);
      if (bar.dataset.height !== height) {
        bar.dataset.height = height;
        bar.style.height = height+'%';
      }
    });
    setText(hour.lastChild,i%2===0 ? label : '');
  });
  const empty = chart.querySelector('p');
  if (max) empty?.remove();
  else if (!empty) {
    const note = document.createElement('p');
    note.append(element('span','No finished runs'));
    chart.append(note);
  }
}
function draw({nodes,runs,wakes},previous) {
  setText($('#time'), 'Last updated · '+clock.format(lastUpdated));
  for (const key of Object.keys(columns)) setText($('#'+key+'-count'),snapshot[key].length);
  if (view!=='dashboard') {
    if (!previous || previous[view]!==snapshot[view]) drawList();
    return;
  }
  const now = Math.floor(Date.now()/1000)+1;
  const metrics = [
    ['Approved nodes',nodes.filter(n=>n.status==='APPROVED').length+' / '+nodes.length,'good'],
    ['Running',runs.filter(r=>r.state==='RUNNING').length,''],
    ['Failed or hung · 24 h',runs.filter(r=>['FAILED','HUNG'].includes(r.state) && r.finished_at>=now-86400).length,'bad'],
    ['Unacknowledged wakes',wakes.filter(w=>w.state!=='ACKED').length,'wait']
  ];
  metrics.forEach(([label,value,color],i)=>{
    let box = $('#metrics').children[i];
    if (!box) {
      box = element('div','','tm-kpi');
      box.append(element('div',label,'tm-kpi__label'),element('div',''));
      $('#metrics').append(box);
    }
    const field = box.lastChild;
    const cls = 'tm-kpi__value '+(value?color:'');
    if (field.className !== cls) field.className = cls;
    setText(field,value);
  });
  drawChart(runs,now);
  if (!previous || previous.runs !== runs) recent(runs);
}
async function refresh() {
  if (refreshing) return;
  const includeTests = showTests.checked;
  refreshing = true;
  clearTimeout(timer);
  try {
    const entries = await Promise.all(Object.keys(columns).map(async key=>{
      const filter = key==='nodes' || includeTests ? '' : '?include_tests=false';
      const response = await fetch('/api/v1/'+key+filter,{cache:'no-store',signal:AbortSignal.timeout(4500)});
      if (!response.ok) throw Error(response.status);
      const rows = await response.json();
      if (!Array.isArray(rows)) throw Error('Invalid collection');
      const old = snapshot?.[key];
      return [key, old && JSON.stringify(old) === JSON.stringify(rows) ? old : rows];
    }));
    if (showTests.checked!==includeTests) return;
    const previous = snapshot;
    snapshot = Object.fromEntries(entries);
    lastUpdated = Date.now();
    draw(snapshot,previous);
    setStatus('live','Connected');
  } catch {
    setStatus('error',snapshot ? 'Data out of date' : 'Connection failed');
    if (!snapshot) drawList();
  } finally {
    refreshing = false;
    timer = setTimeout(refresh,showTests.checked===includeTests ? 5000 : 0);
  }
}
window.addEventListener('hashchange', navigate);
$('#refresh').onclick = refresh;
$('#search').oninput = drawList;
navigate();
const themes = $('#themes');
try {
  const saved = localStorage.getItem('tm-theme');
  for (const input of themes.querySelectorAll('input')) {
    if (input.value === saved) input.checked = true;
  }
} catch {}
document.documentElement.dataset.tmTheme = themes.querySelector(':checked').value;
themes.onchange = event => {
  const theme = event.target.value;
  document.documentElement.dataset.tmTheme = theme;
  try { localStorage.setItem('tm-theme', theme); } catch {}
};
refresh();
