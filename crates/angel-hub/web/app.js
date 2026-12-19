const $ = selector => document.querySelector(selector);
const element = (tag, text, cls = '') => {
  const el = document.createElement(tag);
  el.textContent = text ?? '—';
  el.className = cls;
  return el;
};
const date = seconds => seconds ? new Date(seconds * 1000).toLocaleString('pl-PL') : '—';
const columns = {
  nodes: {hostname:'Węzeł',status:'Status',last_seen_at:'Ostatni kontakt',capabilities:'Możliwości',id:'ID węzła'},
  runs: {hostname:'Węzeł',state:'Stan',started_at:'Start',finished_at:'Koniec',exit_code:'Kod',fail_reason:'Przyczyna',wake_state:'Wybudzenie',run_id:'ID zadania',session_id:'Sesja',account_id:'Konto'},
  wakes: {account_id:'Konto',state:'Stan',event_type:'Zdarzenie',attempts:'Próby',next_attempt_at:'Kolejna próba',last_error:'Ostatni błąd',run_id:'ID zadania',id:'ID wybudzenia'}
};
let view = 'nodes', snapshot, timer;
function drawTable() {
  const query = $('#search').value.toLowerCase().trim();
  const header = document.createElement('tr');
  for (const name of Object.values(columns[view])) header.append(element('th',name));
  $('thead').replaceChildren(header);
  const rows = document.createDocumentFragment();
  for (const record of snapshot?.[view] ?? []) {
    const row = document.createElement('tr');
    const values = [];
    for (const key of Object.keys(columns[view])) {
      let value = record[key];
      if (key.endsWith('_at')) value = date(value);
      if (Array.isArray(value)) value = value.join(', ');
      values.push(value);
      const cell = element('td',value);
      if (value && ['status','state','wake_state'].includes(key)) {
        const color = ['FAILED','HUNG','REVOKED'].includes(value) ? 'bad'
          : ['APPROVED','RUNNING','DONE','ACKED'].includes(value) ? 'good' : 'wait';
        cell.replaceChildren(element('span',value,'state '+color));
      }
      row.append(cell);
    }
    if (values.join(' ').toLowerCase().includes(query)) rows.append(row);
  }
  const count = rows.childElementCount;
  $('tbody').replaceChildren(rows);
  $('#info').textContent = !snapshot ? 'Brak danych z Huba' : count ? 'Liczba wyników: '+count :
    query ? 'Brak pasujących wyników' : {nodes:'Brak węzłów',runs:'Brak zadań',wakes:'Brak wybudzeń'}[view];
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
  chart.replaceChildren();
  bins.forEach((counts,i) => {
    const hour = element('div','','hour');
    const stack = element('div','','stack');
    const label = new Date((start+i*3600)*1000).toLocaleTimeString('pl-PL',{hour:'2-digit',minute:'2-digit'});
    const tip = label+' · Ukończone: '+counts[0]+' · Błędy i zawieszenia: '+counts[1]+' · Zatrzymane: '+counts[2];
    hour.dataset.tmTip = tip;
    hour.setAttribute('aria-label',tip);
    hour.tabIndex = 0;
    counts.forEach((n,j) => {
      const bar = element('i','',['good','bad',''][j]);
      bar.style.height = (100*n/(max||1))+'%';
      stack.append(bar);
    });
    hour.append(stack,element('span',i%2===0 ? label : ''));
    chart.append(hour);
  });
  if (!max) {
    const empty = document.createElement('p');
    empty.append(element('span','Brak zakończonych zadań'));
    chart.append(empty);
  }
}
function draw({nodes,runs,wakes}) {
  const now = Math.floor(Date.now()/1000)+1;
  const metrics = [
    ['Zatwierdzone węzły',nodes.filter(n=>n.status==='APPROVED').length+' / '+nodes.length,'good'],
    ['W toku',runs.filter(r=>r.state==='RUNNING').length,''],
    ['Błędy i zawieszenia · 24 h',runs.filter(r=>['FAILED','HUNG'].includes(r.state) && r.finished_at>=now-86400).length,'bad'],
    ['Wybudzenia bez potwierdzenia',wakes.filter(w=>w.state!=='ACKED').length,'wait']
  ];
  $('#metrics').replaceChildren(...metrics.map(([label,value,color])=>{
    const box = element('div','','tm-kpi');
    box.append(element('div',label,'tm-kpi__label'),element('div',value,'tm-kpi__value '+(value?color:'')));
    return box;
  }));
  drawChart(runs,now);
  drawTable();
}
async function refresh() {
  clearTimeout(timer);
  $('#refresh').disabled = true;
  try {
    const entries = await Promise.all(Object.keys(columns).map(async key=>{
      const response = await fetch('/api/v1/'+key,{cache:'no-store',signal:AbortSignal.timeout(4500)});
      if (!response.ok) throw Error(response.status);
      const rows = await response.json();
      if (!Array.isArray(rows)) throw Error('Invalid collection');
      return [key,rows];
    }));
    snapshot = Object.fromEntries(entries);
    draw(snapshot);
    $('#time').textContent = 'Ostatni odczyt · '+new Date().toLocaleTimeString('pl-PL');
    $('#status').textContent = 'Połączono';
    $('#status').className = 'live';
  } catch {
    $('#status').className = 'error';
    $('#status').textContent = snapshot ? 'Dane nieaktualne' : 'Błąd odczytu';
    if (!snapshot) drawTable();
  } finally {
    $('#refresh').disabled = false;
    timer = setTimeout(refresh,5000);
  }
}
for (const tab of document.querySelectorAll('[data-view]')) tab.onclick = () => {
  $('.tm-tab[aria-selected=true]').setAttribute('aria-selected','false');
  tab.setAttribute('aria-selected','true');
  view = tab.dataset.view;
  $('#search').value = '';
  $('.scroll').scrollTo(0,0);
  drawTable();
};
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
