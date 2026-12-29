import { readChartTokens, createEChartsTheme } from './vendor/the-mechanics/adapters/echarts.js';
import { confirmDialog, toast, validateInline, enhanceClearable } from './vendor/the-mechanics/the-mechanics.js';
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
function storageWarning() {
  $('#zone-hint').textContent='Browser storage unavailable. Settings may reset on reload.';
}
function saveSetting(key,value) {
  try { localStorage.setItem(key,value); } catch { storageWarning(); }
}
function filterTests() {
  if (timelineName) {
    resetTimeline();
    showDetails(null);
    $('#steps').replaceChildren();
    setText($('#session-meta'),'');
    $('#charts').hidden=true;
  }
  for (const key of Object.keys(pages)) pages[key]=1;
  recentPageAnchor=0;
  refresh();
}
showTests.onchange=()=>{
  saveSetting(testsKey,String(showTests.checked));
  filterTests();
};
const zonePicker = $('#time-zone');
const browserZone = Intl.DateTimeFormat().resolvedOptions().timeZone;
const zones = new Set(['Europe/Warsaw', ...(Intl.supportedValuesOf?.('timeZone') ?? [])]);
const zoneKey = 'agent-angel-time-zone';
zonePicker.add(new Option('UTC','UTC'));
zonePicker.add(new Option('Browser time zone ('+browserZone+')','local'));
for (const zone of [...zones].sort()) zonePicker.add(new Option(zone,zone));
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
  saveSetting(zoneKey,zonePicker.value);
  if (snapshot) draw(snapshot);
};
const shared = {session_name:'Session',run_name:'Run',run_id:'Run ID',hostname:'Node',tags:'Tags',memo_title:'Memo'};
const columns = {
  sessions:{tags:'Tags',name:'Session',display_name:'Title',hostname:'Node',activity:'Status',queue:'Queue',run_count:'Runs',memo_title:'Last memo',created_at:'Created',closed_at:'Closed',id:'Session ID'},
  nodes: {hostname:'Node',status:'Status',last_seen_at:'Last seen',capabilities:'Capabilities',id:'Node ID'},
  runs: {...shared,step:'Step',state:'State',queue:'Queue',stop_reason:'Stop requested because',started_at:'Start',finished_at:'Finished',exit_code:'Exit code',fail_reason:'Failure reason',wake_state:'Wake',memo_path:'Memo path',memo_sha256:'Memo SHA-256',account_id:'Account',account_name:'Account name'},
  wakes: {...shared,account_id:'Account',account_name:'Account name',state:'State',event_type:'Event',attempts:'Attempts',next_attempt_at:'Next attempt',last_error:'Last error',id:'Wake ID'},
  quotas: {provider:'Provider',display_name:'Profile',email:'Email',status:'Status',remaining_5h_pct:'5h remaining',remaining_weekly_pct:'Weekly remaining',required_pct:'Required',retry_after_secs:'Retry after',error:'Error',id:'Profile ID'}
};
const formatPct = value => typeof value === 'number' && Number.isFinite(value) ? value.toFixed(1)+'%' : '—';
const quotaStatusLabel = status => ({ok:'OK',low:'LOW',exhausted:'EXHAUSTED',stale:'STALE',missing:'MISSING',disabled:'DISABLED',error:'ERROR'})[status] || String(status || 'unknown').toUpperCase();
let quotasData = [], quotasError = '', quotasFetchedAt = 0, quotasLoaded = false;
const showDisabledQuotas = $('#show-disabled-quotas');
showDisabledQuotas.onchange = () => {
  quotasFetchedAt = 0;
  refresh();
};
const short = value => value?.slice(0,8) || '—';
const stepName = run => run.run_name || (run.step ? '#'+run.step : 'Run');
function dashboardMemo(cell,title) {
  const full=title || '—';
  let text=cell.firstElementChild;
  if (!text) {
    text=element('span',full,'tm-truncate');
    text.tabIndex=0;
    text.setAttribute('data-tm-tip-overflow','');
    cell.replaceChildren(text);
  }
  setText(text,full);
  text.dataset.tmTip=full;
}
function plainClick(event) {
  return !event.ctrlKey && !event.metaKey && !event.shiftKey && !event.altKey && event.button===0;
}
function sessionLink(el,name,record) {
  if (!name) {setText(el,'—');return;}
  if (el.firstElementChild?.textContent===name) return;
  const link=element('a',name);
  link.href='#sessions/'+encodeURIComponent(name);
  if (record) link.onclick=event=>{
    if (!plainClick(event)) return;
    event.preventDefault();
    const origin={view,id:keyOf(record),step:record.run_id,query:$('#search').value,page:pages[view],state:$('#status-filter').value,tag:$('#tag-filter').value,
      y:window.scrollY};
    history.pushState({origin},'',link.href);
    navigate();
  };
  el.replaceChildren(link);
}
const pages={dashboard:1,sessions:1,runs:1,wakes:1};
let pageData, summaryData, selectPageEnd=false;
let recentPageSize=0, recentPageAnchor=0;
const timeRange=$('#time-range');
function fitRecentPage() {
  const panel=$('#recent-runs-panel');
  const table=$('#recent-runs');
  const wrap=table.parentElement;
  const footer=$('#recent-pagination');
  const rootFont=parseFloat(getComputedStyle(document.documentElement).fontSize);
  const expanded=zoomedPanel===panel;
  let height=parseFloat(getComputedStyle(wrap).maxHeight);
  if (expanded) {
    const dialogStyle=getComputedStyle(zoomDialog);
    const footerStyle=getComputedStyle(footer);
    const footerHeight=footer.getBoundingClientRect().height ||
      parseFloat(footerStyle.getPropertyValue('--tm-control-sm'))*rootFont +
      parseFloat(footerStyle.paddingTop)+parseFloat(footerStyle.paddingBottom)+parseFloat(footerStyle.borderTopWidth);
    height=parseFloat(dialogStyle.maxHeight)-parseFloat(dialogStyle.borderTopWidth)-
      parseFloat(dialogStyle.borderBottomWidth)-panel.querySelector('[data-expand-head]').getBoundingClientRect().height-footerHeight;
  }
  const headerHeight=matchMedia('(max-width:639px)').matches ? 0 : table.tHead.getBoundingClientRect().height;
  const firstRow=table.tBodies[0].rows[0];
  const rowHeight=firstRow?.getBoundingClientRect().height ||
    parseFloat(getComputedStyle(table).getPropertyValue('--tm-row'))*rootFont*
      (matchMedia('(max-width:639px)').matches ? table.tHead.rows[0].cells.length : 1);
  const scrollbarHeight=wrap.offsetHeight-wrap.clientHeight;
  // The API clamps the size to 100. Keep the current record in view on resize.
  const size=Math.max(1,Math.min(100,Math.floor((height-headerHeight-scrollbarHeight)/rowHeight)));
  if (size===recentPageSize) return false;
  pages.dashboard=Math.floor(recentPageAnchor/size)+1;
  recentPageSize=size;
  return true;
}
function resizeRecentPage() {
  if (view==='dashboard' && fitRecentPage()) refresh();
}
function pagination(target,data,change) {
  target.hidden=!data || !data.total;
  if (target.hidden) {delete target.dataset.signature;return;}
  const {page,size,total}=data;
  const last=Math.ceil(total/size);
  const info=element('span',((page-1)*size+1)+'–'+Math.min(page*size,total)+' of '+total,'tm-pagination__info');
  const button=(label,value,description)=>{
    const control=element('button',label,'tm-pagination__page');
    control.type='button';
    control.setAttribute('aria-label',description);
    control.disabled=value<1 || value>last;
    if (value===page && typeof label==='number') control.setAttribute('aria-current','page');
    control.onclick=()=>{if (value!==page) change(value);};
    return control;
  };
  const start=Math.max(1,Math.min(page-2,last-4));
  const end=Math.min(last,start+4);
  const signature=JSON.stringify([page,size,total]);
  if (target.dataset.signature===signature) return;
  target.dataset.signature=signature;
  target.replaceChildren(info,button('‹',page-1,'Previous page'),
    ...Array.from({length:end-start+1},(_,i)=>button(start+i,start+i,'Page '+(start+i))),
    button('›',page+1,'Next page'));
}
function changePage(page) {
  pages[view]=page;
  if (view==='dashboard') recentPageAnchor=(page-1)*recentPageSize;
  selected=undefined;
  refresh();
}
let view = 'nodes', snapshot, timer, refreshing = false, refreshQueued = false;
function setText(el, value) {
  if (el.textContent !== String(value)) el.textContent = value;
}
function setStatus(state, message) {
  if ($('#status').className !== state) $('#status').className = state;
  setText($('#status'), message);
  const alert=$('#dashboard-alert');
  alert.hidden=state!=='error';
  if (!alert.hidden) alert.replaceChildren(alertBox(message,'Refresh to retry the connection.','warning').box);
}
const labels = {dashboard:'Dashboard',sessions:'Sessions',nodes:'Nodes',runs:'Runs',wakes:'Wakes',quotas:'Quotas'};
const keyOf = row => row.id ?? row.run_id;
const display = (row,key) => ['id','session_id','run_id','node_id'].includes(key) ? short(row[key])
  : key==='memo_sha256' ? row[key]?.slice(0,12) || '—'
  : key.endsWith('_at') ? date(row[key])
  : Array.isArray(row[key]) ? row[key].join(', ') : row[key] ?? '—';
const tone = state => state==='RUNNING' ? 'running'
  : ['FAILED','HUNG','REVOKED'].includes(state) ? 'bad'
  : ['ACTIVE','APPROVED','DONE','ACKED'].includes(state) ? 'good' : 'wait';

function recent(runs) {
  const body = $('#recent-runs tbody');
  const latest = runs;
  latest.forEach((run,i) => {
    const row = body.rows[i] || body.insertRow();
    ['session_name','run_name','run_id','hostname','state','started_at','exit_code','memo_title'].forEach((key,j)=>{
      const cell = row.cells[j] || row.insertCell();
      if (key==='session_name') sessionLink(cell,run.session_name);
      else if (key==='memo_title') dashboardMemo(cell,run.memo_title);
      else if (key==='run_name') setText(cell,stepName(run)+(run.is_test?' · TEST':''));
      else setText(cell,display(run,key));
      if (key==='state') cell.replaceChildren(element('span',run.state,badgeClass(run.state)));
      cell.dataset.label=$('#recent-runs thead tr').cells[j].textContent;
      const cls = key==='session_name'?'tm-cell-primary':['run_id','started_at'].includes(key) ? 'tm-mono' : '';
      if (cell.className!==cls) cell.className=cls;
    });
  });
  while (body.rows.length>latest.length) body.deleteRow(-1);
  $('#info').hidden = !!latest.length;
  setText($('#info'),'No runs yet');
  pagination($('#recent-pagination'),pageData,changePage);
  requestAnimationFrame(resizeRecentPage);
}

let selected, approvalPending = false;
const memoDialog=$('#memo-preview');
const memoFrame=memoDialog.querySelector('iframe');
const previewMemo=$('#preview-memo'), downloadMemo=$('#download-memo');
let memoRun, memoRequest, memoHtml;
memoDialog.onclose=()=>{
  memoHtml=undefined;
  memoFrame.removeAttribute('srcdoc');
  $('#save-memo').onclick=null;
};
function renderMemo() {
  const style=getComputedStyle(memoFrame);
  const tokens=['--tm-surface','--tm-text','--tm-text-2','--tm-inset',
    '--tm-line-2','--tm-link','--tm-link-hover','--tm-font-prose','--tm-text-lg','--tm-font-mono'];
  const palette=tokens.map(token=>token+':'+style.getPropertyValue(token).trim()).join(';');
  memoFrame.srcdoc=`<!doctype html><meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'">
    <style>
      :root{${palette};color-scheme:${style.colorScheme}}
      html,body{background:var(--tm-surface);color:var(--tm-text)}
      body{font:var(--tm-text-lg)/1.6 var(--tm-font-prose);overflow-wrap:anywhere;margin:0 12px 0 0}
      pre,code{background:var(--tm-inset);color:var(--tm-text)}
      pre{white-space:pre-wrap;padding:12px;border:1px solid var(--tm-line-2)}
      code{font-family:var(--tm-font-mono);font-size:.92em}
      a{color:var(--tm-link)}a:hover{color:var(--tm-link-hover)}
      blockquote{margin-left:0;padding-left:16px;border-left:3px solid var(--tm-line-2);color:var(--tm-text-2)}
      hr{border:0;border-top:1px solid var(--tm-line-2)}
      body>:first-child{margin-top:0}
    </style>${memoHtml}`;
}
function memoActions(run) {
  if (memoRun?.run_id!==run?.run_id) {
    memoRequest?.abort();
    memoRequest=null;
    memoDialog.close();
    setText($('#memo-status'),'');
  }
  memoRun=run;
  $('#memo-actions').hidden=!run || !(run.memo_path || run.memo_title);
  if ($('#memo-actions').hidden) return;
  setText($('#memo-title'),run.memo_title || '');
  setText($('#memo-sha'),'sha: '+short(run.memo_sha256));
  $('#memo-sha').hidden=!run.memo_sha256;
  setText($('#memo-path'),run.memo_path || '');
  $('#memo-path').dataset.tmTip=run.memo_path || '';
  $('.memo-path').hidden=!run.memo_path;
  $('#copy-path').onclick=()=>copyValue($('#copy-path'),run.memo_path);
  const online=!!run.memo_path && snapshot?.nodes.some(n=>n.id===run.node_id && n.memo_online);
  previewMemo.disabled=downloadMemo.disabled=!online || !!memoRequest;
  if (!online) setText($('#memo-status'),'Node offline or memo access disabled.');
  else if (!memoRequest && $('#memo-status').textContent.startsWith('Node offline')) setText($('#memo-status'),'');
}
async function requestMemo(download) {
  const run=memoRun;
  const controller=new AbortController();
  memoRequest=controller;
  memoActions(run);
  setText($('#memo-status'),'Reading memo…');
  const timeout=setTimeout(()=>controller.abort(),7000);
  try {
    const response=await fetch('/api/v1/memos/'+encodeURIComponent(run.run_id),
      {cache:'no-store',signal:controller.signal});
    if (!response.ok) throw Error();
    const data=await response.json();
    if (controller!==memoRequest) return;
    setText($('#memo-status'),'');
    const save=()=>{
      const link=document.createElement('a');
      link.href=URL.createObjectURL(new Blob([data.text],{type:'text/markdown;charset=utf-8'}));
      link.download='memo-'+short(run.run_id)+'.md';
      link.click();
      setTimeout(()=>URL.revokeObjectURL(link.href),1000);
    };
    if (download && !data.changed) return save();
    setText($('#memo-heading'),'Memo · '+stepName(run)+' · '+short(run.run_id));
    $('#memo-warning').hidden=!data.changed;
    $('#save-memo').onclick=save;
    memoHtml=data.html;
    renderMemo();
    memoDialog.showModal();
  } catch {
    if (controller===memoRequest) setText($('#memo-status'),'Memo unavailable. Check the node, file and workspace permissions.');
  } finally {
    clearTimeout(timeout);
    if (controller===memoRequest) {
      memoRequest=null;
      memoActions(memoRun);
    }
  }
}
previewMemo.onclick=()=>requestMemo(false);
downloadMemo.onclick=()=>requestMemo(true);

const commandPanel=$('#run-command'), commandText=$('#command-text'), copyCommand=$('#copy-command');
let commandRequest, copyTimer;
function shellArgument(arg,index) {
  // A bare first word can be interpreted as a shell keyword or assignment.
  const keyword=/^(if|then|else|elif|fi|do|done|case|esac|while|until|for|in|time|function|select|coproc)$/;
  if (/^[A-Za-z0-9_@%+,./:=-]+$/.test(arg) && (index || (!arg.includes('=') && !keyword.test(arg)))) return arg;
  return "'"+arg.replaceAll("'","'\\''")+"'";
}
async function showCommand(runId) {
  if (commandPanel.dataset.run===(runId || '')) return;
  commandRequest?.abort();
  clearTimeout(copyTimer);
  commandPanel.dataset.run=runId || '';
  commandPanel.hidden=!runId;
  copyCommand.disabled=true;
  setText(copyCommand,'Copy');
  setText(commandText,runId?'Loading…':'');
  if (!runId) return;
  const controller=new AbortController();
  commandRequest=controller;
  const timeout=setTimeout(()=>controller.abort(),5000);
  try {
    const response=await fetch('/api/v1/runs/'+encodeURIComponent(runId),{cache:'no-store',signal:controller.signal});
    if (!response.ok) throw Error();
    const {command}=await response.json();
    if (controller!==commandRequest) return;
    if (!Array.isArray(command) || !command.length || !command.every(s=>typeof s==='string')) throw Error();
    setText(commandText,command.map(shellArgument).join(' '));
    copyCommand.disabled=false;
  } catch {
    if (controller===commandRequest) setText(commandText,'Command unavailable');
  } finally {clearTimeout(timeout);}
}
copyCommand.onclick=async ()=>{
  const id=commandPanel.dataset.run;
  let copied=false;
  try {
    if (navigator.clipboard) {
      await navigator.clipboard.writeText(commandText.textContent);
      copied=true;
    } else {
      // LAN previews served over HTTP do not have the Clipboard API.
      const selection=window.getSelection();
      selection.selectAllChildren(commandText);
      copied=document.execCommand('copy');
      if (copied) selection.removeAllRanges();
    }
  } catch {}
  if (id!==commandPanel.dataset.run) return;
  if (!copied) window.getSelection().selectAllChildren(commandText);
  setText(copyCommand,copied?'Copied':'Copy manually');
  clearTimeout(copyTimer);
  copyTimer=setTimeout(()=>setText(copyCommand,'Copy'),2000);
};

function tagsOf(record) {
  const tags=record?.tags || [];
  return record?.is_test && !tags.includes('test') ? [...tags,'test'] : tags;
}
function tagChip(tag) {
  return element('span',tag,'tm-chip'+(tag==='test'?' tm-text-warning':''));
}
function tagMatches(record, query) {
  return query.startsWith('tag:') ? tagsOf(record).includes(query.slice(4).trim()) : null;
}
function renderTags(container,record,session=false) {
  container.hidden=!record;
  if (!record) {container.replaceChildren();delete container.dataset.signature;return;}
  const id=session ? record.id : record.run_id;
  const tags=record.tags || [];
  const inherited=!session && record.session_test && !tags.includes('test');
  const signature=JSON.stringify([id,tags,inherited]);
  if (container.dataset.signature===signature) return;
  container.dataset.signature=signature;
  const label=element('span','Tags','tm-label');
  const form=element('form','','row tag-form');
  form.noValidate=true;
  form.hidden=true;
  const input=element('input','','tm-input');
  input.placeholder='Tag name';
  input.setAttribute('aria-label','Tag name');
  input.required=true;
  const submit=element('button','Add','tm-btn tm-btn--sm tm-btn--primary');
  submit.type='submit';
  const quick=element('button','test','tm-btn tm-btn--sm');
  quick.type='button';
  quick.hidden=tags.includes('test');
  const cancel=element('button','Cancel','tm-btn tm-btn--sm tm-btn--ghost');
  cancel.type='button';
  const add=element('button','+ Tag','tm-btn tm-btn--sm tm-btn--ghost');
  const hint=element('small','','tm-field__error tag-feedback');
  hint.setAttribute('role','status');
  let pending=false;
  async function change(tag,adding) {
    if (pending) return;
    tag=tag.trim().toLowerCase();
    if (!/^[a-z0-9_-]{1,32}$/.test(tag)) {
      setText(hint,'Use 1–32 letters, digits, - or _.');return;
    }
    pending=true;
    try {
      const url='/api/v1/'+(session?'sessions':'runs')+'/'+encodeURIComponent(id)+'/tags';
      const response=await fetch(adding?url:url+'/'+encodeURIComponent(tag),{
        method:adding?'POST':'DELETE',headers:{'Content-Type':'application/json'},
        ...(adding?{body:JSON.stringify({tag})}:{}),signal:AbortSignal.timeout(8000)
      });
      const result=await response.json();
      if (!response.ok) throw Error(result.error || 'Tag could not be updated');
      if (container.dataset.signature===signature) {
        form.hidden=true;add.hidden=false;
        setText(hint,'');
        renderTags(container,{...record,...result,id:record.id,run_id:record.run_id},session);
      }
      if (adding && tag==='test' && !showTests.checked && timelineName && (session || sessionData?.runs.length===1)) location.hash='sessions';
      await refresh();
    } catch (error) {setText(hint,error.message || 'Tag could not be updated');}
    finally {pending=false;}
  }
  form.onsubmit=event=>{event.preventDefault();change(input.value,true);};
  quick.onclick=()=>change('test',true);
  add.onclick=()=>{form.hidden=false;add.hidden=true;input.focus();};
  cancel.onclick=()=>{form.hidden=true;add.hidden=false;setText(hint,'');add.focus();};
  form.append(input,submit,quick,cancel);
  const chips=tags.map(tag=>{
    const chip=tagChip(tag);
    const remove=element('button','×','tm-chip__remove');
    remove.setAttribute('aria-label','Remove tag '+tag);
    remove.onclick=()=>change(tag,false);
    chip.append(remove);
    return chip;
  });
  if (inherited) {
    const chip=tagChip('test');
    chip.dataset.tmTip='Inherited from session';
    chips.push(chip);
  }
  container.replaceChildren(label,...chips,add,form,hint);
  enhanceClearable(form);
}
async function copyValue(button,value) {
  if (!value) return;
  let copied=false;
  try {
    if (navigator.clipboard) {
      await navigator.clipboard.writeText(value);copied=true;
    } else {
      const input=element('textarea','');
      input.value=value;
      input.style.position='fixed';input.style.opacity='0';
      document.body.append(input);input.select();
      copied=document.execCommand('copy');input.remove();
    }
  } catch {}
  if (!copied) {await confirmDialog({title:'Copy value',body:value,confirm:'Close',cancel:'Cancel'});return;}
  toast({tone:'success',title:'Copied',timeout:4000});
}
function accountLabel(record) {
  const id=record.account_id;
  return record.account_name || (id && /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/i.test(id)?short(id):id) || '—';
}
function duration(run) {
  if (!run?.started_at) return '—';
  const seconds=Math.max(0,Math.floor((run.finished_at || Date.now()/1000)-run.started_at));
  const pad=value=>String(value).padStart(2,'0');
  return (seconds>=3600?Math.floor(seconds/3600)+'h ':'')+
    Math.floor(seconds/60)%60+'m '+pad(seconds%60)+'s'+(!run.finished_at?' (live)':'');
}
let detailRun;
setInterval(()=>{if (detailRun && !detailRun.finished_at) setText($('#duration-value'),duration(detailRun));},1000);
function field(label,value) {
  const box=element('div','');
  box.append(element('dt',label,'tm-field__label'),element('dd',value,['Started','Finished'].includes(label)?'tm-mono':''));
  return box;
}
function badgeClass(state) {
  const tones={DONE:'success',ACKED:'success',APPROVED:'success',ACTIVE:'success',ok:'success',
    RUNNING:'info',WAKING:'info',READY_TO_WAKE:'info',FAILED:'danger',HUNG:'danger',
    REVOKED:'danger',exhausted:'danger',error:'danger',
    WAITING_QUOTA:'warning',HELD:'warning',PAUSED:'warning',low:'warning',stale:'warning',missing:'warning'};
  return 'tm-badge tm-badge--'+(tones[state]||'pending');
}
function markState(state) {
  if (['DONE','ACKED','APPROVED','ACTIVE','ok'].includes(state)) return 'complete';
  if (['FAILED','HUNG','REVOKED','exhausted','error'].includes(state)) return 'error';
  if (['WAITING_QUOTA','HELD','PAUSED','low','stale','missing'].includes(state)) return 'warning';
  if (['READY_TO_WAKE','WAKING','RUNNING'].includes(state)) return 'active';
  return 'pending';
}
function alertBox(title,body,tone) {
  const box=element('div','','tm-alert'+(tone?' tm-alert--'+tone:''));
  const icon=element('span','','tm-mark tm-icon');
  icon.dataset.state=tone==='danger'?'error':tone==='warning'?'warning':'info';
  icon.setAttribute('aria-hidden','true');
  const content=element('div','');
  content.append(element('div',title,'tm-alert__title'),element('div',body,'tm-alert__body'));
  box.append(icon,content);
  return {box,content};
}
function wakeError(wake) {
  const error=wake.last_error || '';
  // Older Hub versions stored Rust's debug representation of quota values.
  const legacy=error.match(/^quota unavailable: remaining 5h=(?:Some\(([^)]+)\)|None)%, weekly=(?:Some\(([^)]+)\)|None)%, required=10%, provider retry_after=(?:Some\((\d+)\)|None)s; recheck in (\d+)s$/);
  if (!legacy) return error;
  const percent=value=>Number.isFinite(Number(value))?Number(value).toFixed(2)+'%':'unknown';
  const [,fiveHour,weekly,provider,recheck]=legacy;
  return 'Quota unavailable · remaining 5h: '+percent(fiveHour)+', weekly: '+percent(weekly)+' · required: 10%'+(provider?', provider retry after '+provider+'s':'')+' · recheck in '+recheck+'s';
}
function wakeBanner(wake) {
  const tone=['WAITING_QUOTA','HELD'].includes(wake.state)?'warning':'neutral';
  const {box,content}=alertBox('Wake · '+wake.state,'event: '+wake.event_type+' · attempts: '+wake.attempts,tone);
  const actions=element('div','','row');
  if (wake.last_error) content.append(element('p',wakeError(wake),'tm-mono tm-wrap-anywhere'));
  if (wake.next_attempt_at && wake.state!=='ACKED') content.append(element('div','Next attempt: '+date(wake.next_attempt_at),'tm-meta tm-mono'));
  if (['WAITING_QUOTA','HELD','READY_TO_WAKE'].includes(wake.state)) {
    const button=element('button','Set account','tm-btn tm-btn--sm');
    button.onclick=()=>editAccount(wake);
    actions.append(button);
  }
  if (wake.state==='WAITING_QUOTA') {
    const button=element('button','Force wake','tm-btn tm-btn--sm');
    button.onclick=()=>forceWake(wake);
    actions.append(button);
  }
  if (wake.state!=='ACKED') {
    const button=element('button','Dismiss wake','tm-btn tm-btn--sm tm-btn--ghost');
    button.onclick=()=>dismissWake(wake);
    actions.append(button);
  }
  if (actions.children.length) content.append(actions);
  return box;
}
function showDetails(record) {
  const run=(view==='runs' || sessionName) ? record : null;
  const wake=view==='wakes' ? record : null;
  const detail=$('#detail');
  detail.hidden=!record;
  detailRun=run;
  memoActions(run);
  showCommand(run?.run_id);
  $('#run-workdir').hidden=!run;
  if (run) {
    const workdir=run.session_dir || '—';
    setText($('#workdir-text'),workdir);
    $('#copy-workdir').disabled=!run.session_dir;
    $('#copy-workdir').onclick=()=>copyValue($('#copy-workdir'),run.session_dir);
  }
  renderTags($('#run-tags'),run || wake);
  if (!record) return;
  const identity=run || wake;
  $('#run-identity').hidden=!identity;
  $('#detail-badges').hidden=!identity;
  $('#run-metadata').hidden=!run;
  $('#general-fields').hidden=!!run;
  const state=record.state || record.status;
  if (identity) {
    setText($('#detail-name'),stepName(record));
    const badge=$('#detail-state');
    setText($('#detail-state-label'),state);
    badge.querySelector('.tm-mark').dataset.state=markState(state);
    $('#detail-exit').hidden=record.exit_code==null;
    setText($('#detail-exit'),'exit '+record.exit_code);
    $('#detail-step').hidden=!record.step;
    setText($('#detail-step'),'STEP #'+record.step);
    if ($('#copy-id').dataset.run!==record.run_id) {
      $('#copy-id').dataset.run=record.run_id;
      setText($('#copy-id'),short(record.run_id));
    }
    $('#copy-id').onclick=()=>copyValue($('#copy-id'),record.run_id);
    sessionLink($('#detail-session'),record.session_name,record);
    const charts=$('#detail-charts');
    charts.hidden=!record.dashboard_url;
    if (record.dashboard_url) charts.href=record.dashboard_url;
  }
  const wakes=run ? (run.wakes || snapshot?.wakes.filter(w=>w.run_id===run.run_id && w.state!=='ACKED') || []) : wake ? [wake] : [];
  const alertPane=$('#detail-alerts');
  const reasons=run ? [['Pause',run.pause_reason],['Stop requested',run.stop_reason],['Failure',run.fail_reason],
    ['Alert',run.alert && [run.alert.code,run.alert.summary].filter(Boolean).join(' · ')]]
    : view==='quotas' && record.error ? [['Quota error',record.error]] : [];
  const alerts=reasons.filter(([,value])=>value);
  const signature=JSON.stringify([alerts,wakes,zonePicker.value]);
  if (alertPane.dataset.signature!==signature) {
    alertPane.dataset.signature=signature;
    alertPane.replaceChildren(...alerts.map(([label,value])=>{
      return alertBox(label,value,['Failure','Quota error'].includes(label)?'danger':'warning').box;
    }),...wakes.map(wakeBanner));
  }
  alertPane.hidden=!alerts.length && !wakes.length;
  if (run) {
    const grid=$('#run-metadata');
    grid.replaceChildren(field('Node',run.hostname),field('Queue',run.queue||'—'),field('Account',accountLabel(run)),
      field('Started',date(run.started_at)),field('Finished',run.finished_at?date(run.finished_at):run.state==='RUNNING'?'Running…':'—'),
      field('Duration',duration(run)));
    grid.lastChild.lastChild.id='duration-value';
  } else if (view==='quotas') {
    const quotaEntries=[
      ['Provider',record.provider || '—',''],
      ['Profile',record.display_name || record.id,''],
      ['Email',record.email || '—',''],
      ['Status',quotaStatusLabel(record.status),''],
      ['Enabled',record.enabled?'Yes':'No',''],
      ['5h remaining',formatPct(record.remaining_5h_pct),'tm-mono'],
      ['Weekly remaining',formatPct(record.remaining_weekly_pct),'tm-mono'],
      ['Required minimum',formatPct(record.required_pct),'tm-mono'],
      ['Retry after',record.retry_after_secs!=null?record.retry_after_secs+'s':'—','tm-mono'],
      ['Profile ID',record.id,'tm-mono']
    ];
    $('#general-fields').replaceChildren(...quotaEntries.flatMap(([label,val,cls])=>[
      element('dt',label,'tm-field__label'),element('dd',val,cls)
    ]));
  } else {
    const keys=wake ? ['hostname','account_id','created_at','memo_title'] : Object.keys(columns.nodes);
    $('#general-fields').replaceChildren(...keys.flatMap(key=>[
      element('dt',columns[view][key] || key,'tm-field__label'),element('dd',key==='account_id'?accountLabel(record):key==='id'?record.id:display(record,key),key==='id'||key.endsWith('_at')?'tm-mono':'')
    ]));
  }
  const ids=$('#identifiers');
  const raw=Object.entries(record).filter(([k,v])=>v && ['id','run_id','session_id','node_id','account_id','wake_id','memo_sha256'].includes(k));
  for (const w of wakes) {
    if (!wake && record.wake_id!==w.id) raw.push(['wake_id',w.id]);
    if (w.account_id && w.account_id!==record.account_id) raw.push(['wake_account_id',w.account_id]);
  }
  $('#identifiers-container').hidden=!identity;
  const idSignature=JSON.stringify(raw);
  if (ids.dataset.record!==keyOf(record)) {
    ids.dataset.record=keyOf(record);ids.open=false;
  }
  if (ids.dataset.signature!==idSignature) {
    ids.dataset.signature=idSignature;
    ids.querySelector('dl').replaceChildren(...raw.flatMap(([k,v])=>[
      element('dt',k==='id' && wake?'Wake ID':k.replaceAll('_',' '),'tm-label'),element('dd',v,'tm-mono')
    ]));
  }
  const actions=$('#actions');
  if (view==='nodes' && record.status==='PENDING') {
    if (!actions.firstChild) {
      const button=element('button','Approve node','tm-btn tm-btn--primary');
      button.onclick=approve;actions.append(button);
    }
  } else actions.replaceChildren();
}
let wakePending=false, accountTarget;
const accountDialog=$('#account-dialog');
function editAccount(wake) {
  accountTarget=wake;
  $('#account-input').value=wake.account_id || '';
  accountDialog.showModal();
  $('#account-input').select();
}
$('#account-cancel').onclick=()=>accountDialog.close();
validateInline($('#account-form'));
$('#account-form').onsubmit=event=>{
  event.preventDefault();
  const account=$('#account-input').value.trim();
  if (!account) return;
  accountDialog.close();
  changeWake(accountTarget,'account',{account_id:account});
};
async function changeWake(wake,action,body) {
  if (wakePending) return;
  wakePending=true;
  try {
    const response=await fetch('/api/v1/wakes/'+encodeURIComponent(wake.id)+'/'+action,{
      method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify(body),signal:AbortSignal.timeout(8000)
    });
    const data=await response.json();
    if (!response.ok) throw Error(data.error || 'Wake operation failed');
    setText($('#message'),({dismiss:'Wake dismissed.',account:'Account updated.',force:'Forced wake queued for delivery.'})[action]);
    await refresh();
  } catch(error) {setText($('#message'),error.message || 'Wake operation failed');}
  finally {wakePending=false;}
}
function forceWakePrompt(wake) {
  const raw=(wake.last_error || '').trim();
  const reason=wakeError(wake).trim();
  if (raw==='ACK_TIMEOUT') {
    return {
      title:'Retry wake now?',
      body:'The previous wake attempt timed out waiting for an acknowledgment. This queues one new delivery attempt immediately and does not bypass node composer or safety checks.',
      confirm:'Retry wake',cancel:'Cancel',danger:false
    };
  }
  const quota=reason.match(/^Quota unavailable · remaining 5h: ([^,]+), weekly: ([^·]+) · required: (\d+(?:\.\d+)?)%/);
  if (quota) {
    const parsePct=value=>value.trim().endsWith('%')?Number.parseFloat(value):NaN;
    const five=parsePct(quota[1]), weekly=parsePct(quota[2]), required=Number.parseFloat(quota[3]);
    if ((Number.isFinite(five) && five<required) || (Number.isFinite(weekly) && weekly<required)) {
      return {
        title:'Force wake despite low quota?',
        body:'The account is below the required '+quota[3]+'% remaining quota threshold. The agent may hit its limit during the next turn. This bypasses the quota check for one delivery attempt only; node composer and safety checks still apply. '+reason,
        confirm:'Force wake',cancel:'Cancel',danger:true
      };
    }
    return {
      title:'Force wake without verified quota?',
      body:'The Hub could not verify the account quota. This bypasses the quota check for one delivery attempt only; node composer and safety checks still apply. '+reason,
      confirm:'Force wake',cancel:'Cancel',danger:true
    };
  }
  if (/quota|recheck in \d+s$/i.test(raw)) {
    return {
      title:'Force wake without verified quota?',
      body:'The Hub could not verify the account quota. This bypasses the quota check for one delivery attempt only; node composer and safety checks still apply.'+(reason?' '+reason:''),
      confirm:'Force wake',cancel:'Cancel',danger:true
    };
  }
  if (reason) {
    return {
      title:'Retry wake now?',
      body:'The last wake error was not a low-quota block. This queues one delivery attempt immediately (bypassing the quota check if needed); node composer and safety checks still apply. Last error: '+reason,
      confirm:'Retry wake',cancel:'Cancel',danger:false
    };
  }
  return {
    title:'Queue wake now?',
    body:'This wake has not reported a quota error yet. This queues one delivery attempt immediately (bypassing the quota check if needed); node composer and safety checks still apply.',
    confirm:'Force wake',cancel:'Cancel',danger:false
  };
}
async function forceWake(wake) {
  if (wakePending || wake.state!=='WAITING_QUOTA') return;
  if (await confirmDialog(forceWakePrompt(wake))) await changeWake(wake,'force',{});
}
async function dismissWake(wake) {
  if (wakePending || wake.state==='ACKED') return;
  if (await confirmDialog({title:'Dismiss wake?',body:short(wake.id)+'. This stops further delivery attempts. The run is unchanged.',
      confirm:'Dismiss wake',cancel:'Cancel',danger:true})) await changeWake(wake,'dismiss',{});
}
async function approve() {
  const node = snapshot.nodes.find(n=>n.id===selected);
  if (approvalPending || view!=='nodes' || node?.status!=='PENDING') return;
  approvalPending = true;
  try {
    const ok = await confirmDialog({title:'Approve this node?',body:node.hostname+' · '+short(node.id),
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
const zoomDialog=$('#panel-zoom');
const zoomControls=new Map();
let zoomedPanel, zoomSlot, zoomFollowDetail=false;
const expandIcon='M2 6V2h4M10 2h4v4M14 10v4h-4M6 14H2v-4';
const collapseIcon='M2 6h4V2M14 6h-4V2M10 14v-4h4M6 14v-4H2';

function zoomIconButton(label,path) {
  const button=element('button','','tm-btn tm-btn--ghost tm-btn--sm tm-btn--icon');
  button.type='button';
  button.setAttribute('aria-label',label);
  button.dataset.tmTip=label;
  button.innerHTML='<svg class="tm-icon" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" aria-hidden="true"><path d="'+path+'"/></svg>';
  return button;
}
function setZoomButton(panel,active) {
  const button=zoomControls.get(panel).toggle;
  const label=active?'Close expanded panel':'Expand panel';
  button.setAttribute('aria-label',label);
  button.dataset.tmTip=label;
  button.querySelector('path').setAttribute('d',active?collapseIcon:expandIcon);
  button.setAttribute('aria-expanded',String(active));
}
function zoomRecordRows() {
  return Array.from($(sessionName?'#steps':'#list').rows);
}
function moveZoomRecord(delta) {
  const rows=zoomRecordRows();
  const index=rows.findIndex(row=>row.dataset.id===selected);
  const next=rows[index+delta];
  if (index<0) return;
  if (!next) {
    if (!sessionName && pageData) {
      const page=pageData.page+delta;
      if (page>=1 && page<=Math.ceil(pageData.total/pageData.size)) {
        selectPageEnd=delta<0;
        changePage(page);
      }
    }
    return;
  }
  selected=next.dataset.id;
  setText($('#message'),'');
  drawList();
  zoomDialog.scrollTop=0;
}
function updateZoomNavigation() {
  if (!zoomedPanel) return;
  if (zoomedPanel.hidden) {
    const fallback=sessionName?$('#timeline-list'):$('#records');
    if (!fallback.hidden && fallback!==zoomedPanel && view!=='dashboard') showZoomPanel(fallback);
    else zoomDialog.close();
    return;
  }
  const controls=zoomControls.get(zoomedPanel);
  const rows=zoomRecordRows();
  const index=rows.findIndex(row=>row.dataset.id===selected);
  const inspector=zoomedPanel.id==='detail' || (zoomedPanel.id==='timeline-list' && !sessionName);
  controls.navigation.hidden=!inspector;
  controls.back.textContent=sessionName?'Steps':'Records';
  controls.back.setAttribute('aria-label',sessionName?'Back to steps':'Back to records');
  const data=!sessionName && pageData;
  const offset=data?(data.page-1)*data.size:0;
  const total=data?data.total:rows.length;
  controls.previous.disabled=index<0 || index+offset<=0;
  controls.next.disabled=index<0 || index+offset>=total-1;
  setText(controls.position,index>=0?(index+offset+1)+' / '+total:'');
}
function restoreZoomPanel() {
  const previous=zoomedPanel;
  if (!previous) return null;
  const controls=zoomControls.get(previous);
  controls.navigation.hidden=true;
  setZoomButton(previous,false);
  zoomSlot.replaceWith(previous);
  zoomedPanel=undefined;
  zoomSlot=undefined;
  return previous;
}
function showZoomPanel(panel) {
  if (!panel || panel.hidden) return;
  if (zoomedPanel===panel) {updateZoomNavigation();return;}
  const previous=restoreZoomPanel();
  zoomSlot=element('div','');
  zoomSlot.dataset.zoomSlot=panel.id;
  zoomSlot.style.height=panel.getBoundingClientRect().height+'px';
  zoomSlot.setAttribute('aria-hidden','true');
  panel.replaceWith(zoomSlot);
  zoomDialog.append(panel);
  zoomedPanel=panel;
  setZoomButton(panel,true);
  const heading=panel.querySelector('[data-expand-head] :is(h2,h3,strong)');
  zoomDialog.setAttribute('aria-label','Expanded '+(heading?.textContent || 'panel'));
  if (!zoomDialog.open) zoomDialog.showModal();
  zoomDialog.scrollTop=0;
  if (!sessionName && (previous?.id==='timeline-list' || panel.id==='timeline-list') && sessionData) drawTimeline();
  updateZoomNavigation();
  zoomControls.get(panel).toggle.focus({preventScroll:true});
  if (panel.id==='recent-runs-panel' || previous?.id==='recent-runs-panel') resizeRecentPage();
}
for (const panel of document.querySelectorAll('[data-expand-panel]')) {
  const group=element('div','','row');
  group.dataset.zoomControls='';
  const navigation=element('div','','row');
  navigation.hidden=true;
  const back=element('button','Records','tm-btn tm-btn--ghost tm-btn--sm');
  back.type='button';
  back.onclick=()=>showZoomPanel(sessionName?$('#timeline-list'):$('#records'));
  const previous=zoomIconButton('Previous record','M10 3L5 8l5 5');
  const next=zoomIconButton('Next record','M6 3l5 5-5 5');
  previous.onclick=()=>moveZoomRecord(-1);
  next.onclick=()=>moveZoomRecord(1);
  const position=element('span','','tm-meta');
  navigation.append(back,previous,position,next);
  const toggle=zoomIconButton('Expand panel',expandIcon);
  toggle.setAttribute('aria-controls','panel-zoom');
  toggle.setAttribute('aria-expanded','false');
  toggle.onclick=()=>zoomedPanel===panel?zoomDialog.close():showZoomPanel(panel);
  group.append(navigation,toggle);
  const heading=panel.querySelector('[data-expand-head]');
  (heading.querySelector('.tm-panel__actions') ?? heading).append(group);
  zoomControls.set(panel,{toggle,navigation,back,previous,next,position});
}
zoomDialog.addEventListener('close',()=>{
  zoomFollowDetail=false;
  const previous=restoreZoomPanel();
  if (previous?.id==='timeline-list' && !sessionName && sessionData) drawTimeline();
  if (previous && !previous.hidden) zoomControls.get(previous).toggle.focus({preventScroll:true});
  if (previous?.id==='recent-runs-panel') resizeRecentPage();
});
zoomDialog.addEventListener('click',event=>{
  if (event.target===zoomDialog) zoomDialog.close();
});

function detailsButton(id,label='',target='detail') {
  const button = element('button',label,'tm-btn tm-btn--ghost tm-btn--sm');
  button.dataset.recordSelect='';
  button.setAttribute('aria-controls',target);
  button.onclick = () => {
    if (target==='detail' && view==='sessions' && !sessionName) {
      overview={name:timelineName,id:selected,query:$('#search').value,page:pages[view],state:$('#status-filter').value,tag:$('#tag-filter').value,y:window.scrollY,step:id};
      location.hash='sessions/'+timelineName;
      return;
    }
    selected = id;
    setText($('#message'),'');
    drawList();
    if (zoomDialog.open) {
      showZoomPanel(document.getElementById(target));
      return;
    }
    if (matchMedia('(max-width:1199px)').matches) {
      const active=target==='timeline-list' && $('#steps [data-state="RUNNING"]');
      if (active) active.scrollIntoView({block:'center'});
      else document.getElementById(target).scrollIntoView();
    }
  };
  return button;
}
function markSelected(card,id=selected) {
  const active=String(card.dataset.id===id);
  if (card.getAttribute('aria-current')===active) return;
  card.setAttribute('aria-current',active);
  card.setAttribute('aria-selected',active);
}
const recordState = row => row.activity ?? row.state ?? row.status;
function filterOptions(rows) {
  for (const [id,label,values] of [
    ['status-filter','All statuses',rows.map(recordState)],
    ['tag-filter','All tags',rows.flatMap(tagsOf)]
  ]) {
    const select=document.getElementById(id);
    const previous=select.value;
    const options=['',...new Set(values.filter(Boolean).sort())];
    if (previous && !options.includes(previous)) options.push(previous);
    if (JSON.stringify(options)!==JSON.stringify(Array.from(select.options,o=>o.value))) {
      select.replaceChildren(...options.map(value=>new Option(value || label,value)));
      select.value=previous;
    }
  }
}
function filterRecord(record) {
  return (!$('#status-filter').value || recordState(record)===$('#status-filter').value)
    && (!$('#tag-filter').value || tagsOf(record).includes($('#tag-filter').value));
}
function tableHead(target,labels,numeric=[]) {
  const row=element('tr','');
  row.append(...labels.map(label=>element('th',label,numeric.includes(label)?'tm-col-num':'')));
  target.replaceChildren(row);
}
function rowCell(row,value,cls='') {
  const cell=element('td','',cls);
  if (value instanceof Node) cell.append(value);
  else cell.textContent=value ?? '—';
  row.append(cell);
  return cell;
}
function drawList() {
  if (view==='dashboard') return;
  if (sessionName) {drawTimeline();return;}
  const query=$('#search').value.toLowerCase().trim();
  const matches=(row,fields)=>tagMatches(row,query) ?? (tagsOf(row).join(' ').includes(query) || Object.keys(fields).some(k=>String(row[k]??'').toLowerCase().includes(query)));
  const isClientList=view==='nodes' || view==='quotas';
  const all=snapshot?.[view] ?? [];
  if (isClientList) filterOptions(all);
  else if (pageData) filterOptions(pageData.states.map(state=>({state,tags:pageData.tags})));
  const records=isClientList ? all.filter(row=>filterRecord(row) && (!query || matches(row,columns[view]))) : all;
  const current=records.find(r=>keyOf(r)===selected) ?? (selectPageEnd?records.at(-1):records[0]);
  selectPageEnd=false;
  if (selected!==(current && keyOf(current))) setText($('#message'),'');
  selected=current && keyOf(current);
  const headers={sessions:['Session','Node','Status','Runs','Tags'],nodes:['Node','Status','Last seen'],runs:['Run / session','Node','Status','Started','Tags'],wakes:['Run / session','Status','Event','Attempts','Tags'],quotas:['Profile','Provider','Status','5h','Week','Note']};
  tableHead($('#list-head'),headers[view],['Runs','Attempts','5h','Week']);
  const list=$('#list');
  const focused=document.activeElement?.closest('#list tr')?.dataset.id;
  list.replaceChildren(...records.map(record=>{
    const id=keyOf(record), row=element('tr','');
    row.dataset.id=id;
    const name=view==='sessions'?record.display_name || record.name:view==='nodes'?record.hostname:view==='quotas'?record.display_name || record.id:stepName(record);
    const primary=rowCell(row,detailsButton(id,name,view==='sessions'?'timeline-list':'detail'),'tm-cell-primary');
    primary.firstChild.dataset.tmTip=[record.name || record.run_id || id,record.email,record.memo_title,record.fail_reason,record.stop_reason,record.error].filter(Boolean).join(' · ');
    if (view==='quotas' && record.email) {
      primary.append(element('span',record.email,'tm-table__secondary'));
    }
    if (view==='runs' || view==='wakes') {
      const session=element('span','','tm-table__secondary session-link');
      sessionLink(session,record.session_name,record);
      session.append(' · ',element('span',short(record.run_id),'tm-mono'));
      primary.append(session);
    }
    if (view==='sessions' || view==='runs') {
      const node=rowCell(row,record.hostname);
      if (record.queue) node.append(element('span',record.queue,'tm-table__secondary'));
    }
    if (view==='quotas') rowCell(row,record.provider || '—');
    const state=recordState(record);
    const stateCell=rowCell(row,element('span',view==='quotas'?quotaStatusLabel(state):state,badgeClass(state)));
    if (view==='runs' && record.wake_state && record.wake_state!=='ACKED') stateCell.append(element('span',record.wake_state,badgeClass(record.wake_state)));
    if (view==='nodes') rowCell(row,date(record.last_seen_at),'tm-mono');
    if (view==='sessions') rowCell(row,record.run_count,'tm-num');
    if (view==='runs') rowCell(row,date(record.started_at),'tm-mono');
    if (view==='wakes') {rowCell(row,wakeError(record) || record.event_type);rowCell(row,record.attempts,'tm-num');}
    if (view==='quotas') {
      rowCell(row,formatPct(record.remaining_5h_pct),'tm-mono tm-num');
      rowCell(row,formatPct(record.remaining_weekly_pct),'tm-mono tm-num');
      const note=record.error || (record.retry_after_secs!=null?'retry '+record.retry_after_secs+'s':record.status==='disabled'?'disabled':'—');
      rowCell(row,note);
    }
    if (!isClientList) {
      const tags=rowCell(row,'');
      tags.append(...tagsOf(record).map(tagChip));
    }
    Array.from(row.cells).forEach((cell,i)=>cell.dataset.label=headers[view][i]);
    row.onclick=event=>{if (!event.target.closest('button,a')) primary.firstChild.click();};
    markSelected(row);
    return row;
  }));
  if (focused) Array.from(list.rows).find(row=>row.dataset.id===focused)?.querySelector('button').focus({preventScroll:true});
  setText($('#records-title'),labels[view]);
  setText($('#record-count'),records.length+' of '+(isClientList?all.length:pageData?.total ?? 0));
  pagination($('#records-pagination'),isClientList?null:pageData,changePage);
  setText($('#empty'),records.length?'':view==='quotas' && quotasError?quotasError:!snapshot?'No data':'No matching records');
  if (view==='sessions') {
    showDetails(null);
    selectTimeline(current?.name || '');
  } else showDetails(current);
  updateZoomNavigation();
}
let timelineOrigin, revealStep=false, initialStep=false;
let sessionName = '', timelineName = '', sessionData, timelineRequest, overview;
function selectTimeline(name) {
  $('#timeline-list').hidden=!name;
  const back=$('#back-sessions');
  back.hidden=!sessionName;
  back.href='#'+(timelineOrigin?.view ?? 'sessions');
  setText(back.querySelector('span'),timelineOrigin ? labels[timelineOrigin.view] : 'All sessions');
  const open=$('#open-session');
  open.hidden=!!sessionName || !name;
  open.href='#sessions/'+encodeURIComponent(name);
  setText($('#timeline-title'),sessionName?'Steps':name);
  delete $('#timeline-title').dataset.tmTip;
  if (name!==timelineName) {
    if (!sessionName) overview=null;
    resetTimeline();
    timelineName=name;
    initialStep=!!name && !revealStep;
    $('#steps').replaceChildren();
    $('#charts').hidden=true;
    setText($('#session-meta'),'');
    if (name) {
      sessionData=timelinePreview();
      loadTimeline();
    }
  }
  if (name) drawTimeline();
}
function resetTimeline() {
  timelineRequest?.abort();
  timelineRequest = null;
  sessionData = null;
}
function timelinePreview() {
  const session = snapshot?.sessions.find(row=>row.name===timelineName);
  if (!session) return null;
  const runs = snapshot.runs.filter(run=>run.session_id===session.id);
  if (!runs.length || runs.length!==session.run_count) return null;
  // The runs list is newest first. Only the session endpoint includes events.
  return {...session,runs:runs.reverse(),events:[]};
}
async function loadTimeline() {
  const name = timelineName;
  const includeTests = showTests.checked;
  if (timelineRequest) return;
  const controller = new AbortController();
  timelineRequest = controller;
  const timeout = setTimeout(()=>controller.abort(),4500);
  try {
    const response = await fetch('/api/v1/sessions/'+encodeURIComponent(name)+'?include_tests='+includeTests,
      {cache:'no-store',signal:controller.signal});
    if (!response.ok) throw Error();
    const data = await response.json();
    if (timelineName!==name || timelineRequest!==controller || showTests.checked!==includeTests) return;
    setText($('#timeline-note'),'');
    if (JSON.stringify(data)!==JSON.stringify(sessionData) || !$('#steps').children.length) {
      sessionData = data;
      drawTimeline();
    }
  } catch {
    if (name===timelineName && controller===timelineRequest) {
      setText($('#timeline-note'),sessionData?'Timeline may be out of date.':'Session unavailable with the current filters.');
    }
  } finally {
    clearTimeout(timeout);
    if (timelineRequest===controller) timelineRequest=null;
  }
}
function updateEvents(item,history) {
  const summary=item.querySelector('.event-count');
  const counts=['ALERT','WAKE'].map(kind=>{
    const count=history.filter(event=>event.kind===kind).length;
    return count ? count+' '+kind+(count===1?'':'S') : '';
  }).filter(Boolean);
  setText(summary,counts.join(' · '));
  summary.classList.toggle('bad',history.some(event=>event.kind==='ALERT'));
}
function showEvents(history) {
  const events=$('#step-events');
  events.hidden=!history.length;
  history.forEach((event,i)=>{
    const alert=event.kind==='ALERT';
    const text=alert ? [event.code,event.summary] : [event.cause,event.state];
    const row=events.children[i] ?? events.appendChild(element('p',''));
    row.classList.toggle('bad',alert);
    setText(row,[date(event.at),event.kind,...text].filter(Boolean).join(' · '));
  });
  while (events.children.length>history.length) events.lastChild.remove();
}
const stepContent = new WeakMap();
function drawTimeline() {
  renderTags($('#session-tags'),sessionData,true);
  if (!sessionData) {
    showDetails(null);
    setText($('#timeline-note'),'Loading session…');
    updateZoomNavigation();
    return;
  }
  const {hostname,status,runs,events,dashboard_url} = sessionData;
  const title=$(sessionName?'h1':'#timeline-title');
  setText(title,sessionData.display_name || sessionData.name);
  title.dataset.tmTip=sessionData.name;
  const activity=sessionData.activity || status;
  const meta=$('#session-meta');
  const suffix=[sessionData.queue && 'Queue '+sessionData.queue,runs.length+(runs.length===1?' run':' runs')].filter(Boolean).join(' · ');
  meta.replaceChildren(element('span',hostname+' · '+suffix,'tm-meta'),element('span',activity,badgeClass(activity)));
  const charts=$('#charts');
  charts.hidden=!dashboard_url;
  if (dashboard_url) charts.href=dashboard_url;
  const query=sessionName ? $('#search').value.trim().toLowerCase() : '';
  const list=$('#steps');
  const compact=!sessionName && zoomedPanel?.id!=='timeline-list';
  const headers=compact ? ['Step / run','Status','Started'] : ['Step / run','Status','Started','Memo / events'];
  tableHead($('#steps-head'),headers);
  if (sessionName) filterOptions(runs);
  const previous = new Map(Array.from(list.children,li=>[li.dataset.id,li]));
  const grouped=new Map();
  for (const event of events) {
    if (!grouped.has(event.run_id)) grouped.set(event.run_id,[]);
    grouped.get(event.run_id).push(event);
  }
  // Consume the initial position once. Refreshes must respect manual browsing.
  const opening=initialStep;
  initialStep=false;
  const live=opening && !query && runs.find(run=>run.state==='RUNNING');
  const preferred=live?.run_id ?? selected;
  let index=0, current;
  for (const run of runs) {
    const history=grouped.get(run.run_id) ?? [];
    const words=[run.session_name,run.run_name,run.hostname,run.memo_title,run.state,run.run_id,run.queue,run.stop_reason,run.account_name,run.account_id,
      ...tagsOf(run),...history.flatMap(e=>[e.kind,e.code,e.summary,e.state,e.cause])];
    if (sessionName && !filterRecord(run)) continue;
    if (query && !(tagMatches(run,query) ?? words.join(' ').toLowerCase().includes(query))) continue;
    if (!current || run.run_id===preferred) current=run;
    const old=previous.get(run.run_id);
    previous.delete(run.run_id);
    const signature=JSON.stringify([run,zonePicker.value,compact]);
    let item=old;
    if (!old || stepContent.get(old)!==signature) {
      item=element('tr','');
      item.dataset.id=run.run_id;
      item.dataset.state=run.state;
      const title=rowCell(item,detailsButton(run.run_id,'#'+run.step+' · '+stepName(run)),'tm-cell-primary');
      title.append(element('span',short(run.run_id),'tm-table__secondary tm-mono'));
      const state=rowCell(item,element('span',run.state,badgeClass(run.state)));
      if (run.wake_state && run.wake_state!=='ACKED') state.append(element('span',run.wake_state,badgeClass(run.wake_state)));
      const started=date(run.started_at || run.created_at);
      const time=rowCell(item,compact?started.replace(', ',' ').replace(/:\d{2}$/,''):started,'tm-mono');
      if (compact) time.dataset.tmTip=started;
      const memo=compact ? title : rowCell(item,'');
      const memoTitle=element('span',run.memo_title || '—',compact?'tm-table__secondary tm-truncate':'');
      if (compact) {
        memoTitle.tabIndex=0;
        memoTitle.setAttribute('data-tm-tip-overflow','');
      }
      memo.append(memoTitle,element('span','','tm-table__secondary event-count'));
      if (run.stop_reason || run.fail_reason) memo.append(element('span',run.stop_reason || run.fail_reason,'tm-table__secondary'));
      memo.append(...tagsOf(run).map(tagChip));
      Array.from(item.cells).forEach((cell,i)=>cell.dataset.label=headers[i]);
      item.onclick=event=>{if (!event.target.closest('button,a')) title.firstChild.click();};
      stepContent.set(item,signature);
      if (old) old.replaceWith(item);
    }
    if (list.children[index]!==item) list.insertBefore(item,list.children[index] ?? null);
    updateEvents(item,history);
    index++;
  }
  for(const stale of previous.values()) stale.remove();
  if (sessionName) {
    selected=current?.run_id;
    if (overview?.name===sessionName) overview.step=selected;
  }
  for (const item of list.children) markSelected(item,sessionName ? selected : overview?.step ?? null);
  if (sessionName) {
    showDetails(current);
    showEvents(grouped.get(selected) ?? []);
    if (revealStep && current) {
      revealStep=false;
      if (matchMedia('(max-width:1199px)').matches) $('#detail').scrollIntoView();
      else $('#steps [aria-current=true]')?.scrollIntoView({block:'nearest'});
    }
  }
  if (live) {
    const target=list.querySelector('[data-state="RUNNING"]');
    if (target && target.getBoundingClientRect().bottom>window.innerHeight) {
      target.scrollIntoView({block:'nearest'});
    }
  }
  setText($('#timeline-note'),index?'':'No matching runs');
  if (zoomFollowDetail && sessionName && current && zoomDialog.open) {
    zoomFollowDetail=false;
    showZoomPanel($('#detail'));
  }
  updateZoomNavigation();
}

function navigate() {
  const keepZoom=zoomDialog.open;
  if (keepZoom) restoreZoomPanel();
  zoomFollowDetail=false;
  const [name,slug] = location.hash.slice(1).split('/');
  const previousSession=sessionName;
  selectPageEnd=false;
  const restore=previousSession && timelineOrigin?.view===name ? timelineOrigin : null;
  const fromList=view==='sessions' && !sessionName;
  sessionName = name==='sessions' && /^[a-zA-Z0-9_-]{1,80}$/.test(slug||'') ? slug : '';
  timelineOrigin=sessionName ? history.state?.origin : null;
  const returning=previousSession && name==='sessions' && !sessionName;
  const entering=fromList && sessionName && timelineName===sessionName;
  const panel=$('#timeline-list');
  const oldLeft=panel.getBoundingClientRect().left;
  memoActions(null);
  $('#records').hidden=!!sessionName;
  $('#step-events').hidden=true;
  accountDialog.close();
  $('#workspace').classList.toggle('sessions',name==='sessions' && !sessionName);
  view = Object.hasOwn(labels,name) ? name : 'dashboard';
  if (view!=='sessions') {
    overview=null;
    selectTimeline('');
  }
  selected=restore?.id ?? timelineOrigin?.step ?? (entering ? overview?.step : returning ? overview?.id ?? sessionData?.id : undefined);
  revealStep=!!(sessionName && selected);
  initialStep=!!sessionName && !revealStep;
  $('#actions').replaceChildren();
  $('#list').replaceChildren();
  $('#search').value = restore?.query ?? (returning ? overview?.query ?? '' : '');
  setText($('#message'),'');
  delete $('h1').dataset.tmTip;
  setText($('h1'),sessionName || labels[view]);
  document.title = 'Agent Angel · '+labels[view];
  for (const link of document.querySelectorAll('.tm-nav__item')) {
    if (link.hash==='#'+view) link.setAttribute('aria-current','page');
    else link.removeAttribute('aria-current');
  }
  $('#dashboard').hidden = view!=='dashboard';
  $('#filter').hidden = view==='dashboard';
  $('#tag-filter').hidden = view==='quotas' || view==='nodes';
  $('#quota-disabled-wrap').hidden = view!=='quotas';
  if (sessionName) $('#timeline-filter').append($('#filter'));
  else $('#records-title').parentElement.after($('#filter'));
  const listOrigin=restore ?? (returning?overview:null);
  if (!sessionName && Object.hasOwn(pages,view)) pages[view]=listOrigin?.page ?? 1;
  if (view==='dashboard') recentPageAnchor=(pages.dashboard-1)*recentPageSize;
  for (const [id,value] of [['status-filter',listOrigin?.state],['tag-filter',listOrigin?.tag]]) {
    const select=document.getElementById(id);
    if (value && !Array.from(select.options).some(option=>option.value===value)) select.add(new Option(value,value));
    select.value=value || '';
  }
  $('#workspace').hidden = view==='dashboard';
  window.scrollTo(0,0);
  if (sessionName) selectTimeline(sessionName);
  else if ((view==='nodes' || view==='quotas') && snapshot) draw(snapshot);
  else {
    pageData=null;
    $('#records-pagination').hidden=true;
    $('#recent-pagination').hidden=true;
    $('#recent-runs tbody').replaceChildren();
    if (view!=='dashboard' && !returning) showDetails(null);
  }
  refresh();
  if (restore) {
    window.scrollTo(0,restore.y);
    $('#list [aria-current=true] .session-link a')?.focus({preventScroll:true});
  }
  if (returning) {
    window.scrollTo(0,overview?.y ?? 0);
    $('#steps [aria-current=true] button')?.focus({preventScroll:true});
  }
  if (keepZoom) {
    if (view==='dashboard') showZoomPanel($('#run-activity'));
    else if (sessionName) {
      zoomFollowDetail=$('#detail').hidden;
      showZoomPanel(zoomFollowDetail?$('#timeline-list'):$('#detail'));
    } else if (returning && !$('#timeline-list').hidden) showZoomPanel($('#timeline-list'));
    else showZoomPanel($('#records'));
  }
  if (!keepZoom && (entering || returning) && matchMedia('(min-width:1200px) and (prefers-reduced-motion:no-preference)').matches) {
    const dx=oldLeft-panel.getBoundingClientRect().left;
    panel.animate([{transform:'translateX('+dx+'px)',opacity:.5},{transform:'none',opacity:1}],{duration:190,easing:'ease-out'});
  }
}
let finishedChart, finishedChartTheme, chartIndex=0, chartLabels=[], chartBins=[];
const chartElement=$('#chart');
new ResizeObserver(()=>finishedChart?.resize()).observe(chartElement);
chartElement.onkeydown=event=>{
  if (!['ArrowLeft','ArrowRight','Home','End'].includes(event.key) || !finishedChart) return;
  event.preventDefault();
  const last=chartBins.length-1;
  chartIndex=event.key==='Home'?0:event.key==='End'?last:Math.max(0,Math.min(last,chartIndex+(event.key==='ArrowRight'?1:-1)));
  finishedChart.dispatchAction({type:'showTip',seriesIndex:0,dataIndex:chartIndex});
  const counts=chartBins[chartIndex];
  setText($('#chart-readout'),chartLabels[chartIndex]+' · Completed: '+counts[0]+' · Failed or hung: '+counts[1]+' · Stopped: '+counts[2]);
};
function drawChart() {
  if (!summaryData) return;
  const {start,width}=summaryData;
  chartBins=summaryData.bins;
  chartIndex=Math.min(chartIndex,chartBins.length-1);
  const empty=!chartBins.some(bin=>bin.some(Boolean));
  chartElement.hidden=empty;
  $('#chart-empty').hidden=!empty;
  if (empty) {setText($('#chart-readout'),'');return;}
  const theme=document.documentElement.dataset.tmTheme;
  const tokens=readChartTokens();
  if (!finishedChart || finishedChartTheme!==theme) {
    finishedChart?.dispose();
    echarts.registerTheme('agent-angel',createEChartsTheme(tokens));
    finishedChart=echarts.init(chartElement,'agent-angel',{renderer:'svg'});
    finishedChartTheme=theme;
  }
  const formatter=summaryData.now-start>86400?dateTime:clock;
  chartLabels=chartBins.map((_,i)=>formatter.format((start+i*width)*1000));
  finishedChart.resize();
  finishedChart.setOption({
    animation:false,
    grid:{left:4,right:12,top:8,bottom:0,containLabel:true},
    tooltip:{trigger:'axis',axisPointer:{type:'shadow'},renderMode:'richText'},
    xAxis:{type:'category',data:chartLabels,axisLabel:{hideOverlap:true}},
    yAxis:{type:'value',minInterval:1},
    series:['Completed','Failed or hung','Stopped'].map((name,i)=>({
      name,type:'bar',stack:'finished',data:chartBins.map(bin=>bin[i]),
      itemStyle:{color:[tokens.success,tokens.danger,tokens.text3][i]}
    }))
  });
}
function draw({nodes,runs,wakes},previous) {
  setText($('#time'), 'Last updated · '+clock.format(lastUpdated));
  for (const key of Object.keys(columns)) {
    const value = key==='nodes' ? nodes.length
      : key==='quotas' ? (quotasLoaded ? quotasData.filter(q=>q.enabled!==false).length : '')
      : summaryData?.[key] ?? 0;
    setText($('#'+key+'-count'),value);
  }
  if (sessionName) {drawTimeline();return;}
  if (view!=='dashboard') {
    if (view==='runs' && previous?.nodes!==nodes) memoActions(memoRun);
    if (!previous || previous[view]!==snapshot[view] || (view==='quotas' && quotasError)) drawList();
    return;
  }
  if (!summaryData) return;
  const {states,bins,pending}=summaryData;
  const rangeLabel=timeRange.selectedOptions[0].textContent;
  setText($('#finished-runs-title'),'Finished runs · '+rangeLabel);
  const attention=$('#attention-alert');
  attention.hidden=!pending;
  const attentionMessage=pending+' unacknowledged wake'+(pending===1?'':'s');
  if (pending && attention.dataset.message!==attentionMessage) {
    const {box,content}=alertBox('Wakes require attention',attentionMessage,'warning');
    const link=element('a','Open wakes','tm-btn tm-btn--ghost tm-btn--sm');
    link.href='#wakes';
    content.append(link);
    attention.replaceChildren(box);
    attention.dataset.message=attentionMessage;
  }
  const metrics = [
    ['Approved nodes',nodes.filter(n=>n.status==='APPROVED').length+' / '+nodes.length,'good'],
    ['Running',states.RUNNING ?? 0,'running'],
    ['Queued',states.QUEUED ?? 0,'wait'],
    ['Completed · '+rangeLabel,bins.reduce((sum,bin)=>sum+bin[0],0),'good'],
    ['Failed or hung · '+rangeLabel,summaryData.failed,'bad'],
    ['Unacknowledged wakes',pending,'wait']
  ];
  metrics.forEach(([label,value,color],i)=>{
    let box = $('#metrics').children[i];
    if (!box) {
      box = element('div','','tm-kpi');
      box.append(element('div',label,'tm-kpi__label'),element('div',''));
      $('#metrics').append(box);
    }
    setText(box.firstChild,label);
    const field = box.lastChild;
    const cls = 'tm-kpi__value '+(value && color!=='good'?color:'');
    if (field.className !== cls) field.className = cls;
    setText(field,value);
  });
  const summary=$('#state-summary');
  const table=element('table','','tm-table');
  const body=element('tbody','');
  for (const state of Object.keys(states)) {
    const row=element('tr','');
    rowCell(row,element('span',state,badgeClass(state)));
    rowCell(row,states[state],'tm-num');
    body.append(row);
  }
  table.append(body);
  summary.replaceChildren(table);
  if (!summaryData.runs) summary.append(element('p','No runs yet','tm-meta'));
  drawChart();
  recent(runs);
}
async function refresh() {
  if (refreshing) {refreshQueued=true;return;}
  refreshQueued=false;
  const includeTests = showTests.checked;
  refreshing = true;
  clearTimeout(timer);
  try {
    const currentView=view, currentSession=sessionName;
    const collection=currentView==='dashboard'?'runs':currentView;
    if (currentView==='dashboard') fitRecentPage();
    const params=new URLSearchParams({include_tests:includeTests,range:timeRange.value,page:pages[currentView] || 1,
      size:currentView==='dashboard'?recentPageSize:10});
    if (currentView==='dashboard') params.set('order','recent');
    else if (!currentSession) {
      params.set('search',$('#search').value);
      params.set('state',$('#status-filter').value);
      params.set('tag',$('#tag-filter').value);
    }
    const get=async path=>{
      const response=await fetch('/api/v1/'+path,{cache:'no-store',signal:AbortSignal.timeout(4500)});
      if (!response.ok) throw Error(response.status);
      return response.json();
    };
    const includeDisabled = showDisabledQuotas.checked;
    const needQuotas = currentView==='quotas' || !quotasLoaded || (Date.now()-quotasFetchedAt>60000);
    const loadQuotas = async () => {
      if (!needQuotas) return;
      try {
        const response=await fetch('/api/v1/quotas'+(includeDisabled?'?include_disabled=true':''),{cache:'no-store',signal:AbortSignal.timeout(8000)});
        const body=await response.json().catch(()=>({}));
        if (!response.ok) throw Error(body.error || 'HTTP '+response.status);
        quotasData=Array.isArray(body)?body:[];
        quotasError='';
        quotasLoaded=true;
        quotasFetchedAt=Date.now();
      } catch (err) {
        if (currentView==='quotas' || !quotasLoaded) {
          quotasError=err.message || 'Could not load quotas';
          if (currentView==='quotas') quotasData=[];
        }
        quotasFetchedAt=Date.now();
      }
    };
    const [nodes,summary,data]=await Promise.all([
      get('nodes'),get('dashboard-summary?include_tests='+includeTests+'&range='+params.get('range')),
      currentSession || collection==='nodes' || collection==='quotas'?null:get('page/'+collection+'?'+params),
      loadQuotas()
    ]);
    if (showTests.checked!==includeTests || timeRange.value!==params.get('range') || view!==currentView || sessionName!==currentSession || refreshQueued) return;
    const previous=snapshot;
    summaryData=summary;
    const samePage=JSON.stringify(pageData)===JSON.stringify(data);
    pageData=data;
    if (data) {
      pages[currentView]=data.page;
      if (currentView==='dashboard' && recentPageAnchor>=data.total) recentPageAnchor=(data.page-1)*data.size;
    }
    snapshot={nodes,sessions:[],runs:[],wakes:[],quotas:quotasData};
    if (previous && JSON.stringify(previous.nodes)===JSON.stringify(nodes)) snapshot.nodes=previous.nodes;
    if (previous && JSON.stringify(previous.quotas)===JSON.stringify(quotasData)) snapshot.quotas=previous.quotas;
    if (data) snapshot[collection]=samePage && previous ? previous[collection] : data.rows;
    lastUpdated = Date.now();
    draw(snapshot,previous);
    setStatus('live','Connected');
    if (timelineName) await loadTimeline();
  } catch {
    setStatus('error',snapshot ? 'Data out of date' : 'Connection failed');
    if (!snapshot) drawList();
  } finally {
    refreshing = false;
    timer = setTimeout(refresh,!refreshQueued && showTests.checked===includeTests ? 5000 : 0);
  }
}
$('#back-sessions').onclick=event=>{
  if ((timelineOrigin || overview?.name===sessionName) && plainClick(event)) {
    event.preventDefault();
    history.back();
  }
};
window.addEventListener('hashchange', navigate);
window.addEventListener('resize',resizeRecentPage);
$('#refresh').onclick = refresh;
timeRange.onchange=()=>{
  for (const key of Object.keys(pages)) pages[key]=1;
  recentPageAnchor=0;
  refresh();
};
function changeFilter() {
  if (sessionName || view==='nodes' || view==='quotas') drawList();
  else {pages[view]=1;refresh();}
}
$('#search').oninput = changeFilter;
$('#status-filter').onchange = changeFilter;
$('#tag-filter').onchange = changeFilter;
const themes = $('#themes');
function setTheme(theme) {
  if (document.documentElement.dataset.tmTheme===theme) return;
  document.documentElement.dataset.tmTheme=theme;
  if (memoDialog.open && memoHtml!==undefined) renderMemo();
  if (snapshot && view==='dashboard') drawChart();
}
function restoreSettings() {
  try {
    const theme=localStorage.getItem('tm-theme') || 'dark';
    const zone=localStorage.getItem(zoneKey) || 'UTC';
    const tests=localStorage.getItem(testsKey)==='true';
    for (const input of themes.querySelectorAll('input')) {
      if (input.value===theme) input.checked=true;
    }
    setTheme(themes.querySelector(':checked').value);
    zonePicker.value=zone==='UTC' || zone==='local' || zones.has(zone) ? zone : 'UTC';
    setZone();
    const changed=showTests.checked!==tests;
    showTests.checked=tests;
    if (changed && (snapshot || refreshing)) filterTests();
    if (snapshot) draw(snapshot);
  } catch { storageWarning(); }
}
themes.onchange = event => {
  const theme = event.target.value;
  setTheme(theme);
  saveSetting('tm-theme',theme);
};
restoreSettings();
// Browsers can restore form values after module initialization.
window.addEventListener('pageshow',()=>setTimeout(restoreSettings,0));
window.addEventListener('storage',event=>{
  if ([testsKey,zoneKey,'tm-theme',null].includes(event.key)) restoreSettings();
});
navigate();
