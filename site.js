'use strict';
for(const shell of document.querySelectorAll('[data-trace]')){
 const tabs=Array.from(shell.querySelectorAll('.trace-choice'));const panels=tabs.map(t=>document.getElementById(t.hash.slice(1)));const tablist=shell.querySelector('.trace-pickers');tablist.setAttribute('role','tablist');tablist.setAttribute('aria-label','Explore the seat example');
 function select(i,focus){tabs.forEach((tab,j)=>{tab.id='pick-'+panels[j].id;tab.setAttribute('role','tab');tab.setAttribute('aria-selected',String(i===j));tab.setAttribute('aria-controls',panels[j].id);tab.tabIndex=i===j?0:-1;panels[j].hidden=i!==j;panels[j].setAttribute('role','tabpanel');panels[j].setAttribute('aria-labelledby',tab.id);panels[j].tabIndex=0;});if(focus)tabs[i].focus();}
 tabs.forEach((t,i)=>{t.addEventListener('click',e=>{e.preventDefault();select(i,false)});t.addEventListener('keydown',e=>{const x={ArrowRight:(i+1)%tabs.length,ArrowLeft:(i+tabs.length-1)%tabs.length,Home:0,End:tabs.length-1};if(e.key in x){e.preventDefault();select(x[e.key],true)}})});
 function fromURL(){let n=tabs.findIndex(t=>t.hash===location.hash);select(n<0?1:n,false)}fromURL();window.addEventListener('hashchange',fromURL);shell.classList.add('trace-ready');
}
for(const btn of document.querySelectorAll('.copy-code')){
 if(!navigator.clipboard?.writeText)continue;btn.hidden=false;btn.addEventListener('click',async()=>{const target=btn.closest('.inline-command');const status=target.querySelector('[role="status"]');try{await navigator.clipboard.writeText(target.querySelector('code').textContent);status.textContent='Indexing command copied.';btn.setAttribute('aria-label','Indexing command copied');btn.dataset.state='copied';}catch{status.textContent='Copy unavailable. Select and copy the command instead.';}});
}

for(const chooser of document.querySelectorAll('[data-delay]')){
 const out=document.getElementById('wait-hold'), note=document.getElementById('decision');chooser.hidden=false;
 function apply(){const shared=chooser.querySelector('input:checked').value==='shared';out.textContent=shared?'5 min':'Ready now';note.textContent=shared?'The shared edit makes an expired hold wait too.':'Put the delay in cancellation. An expired hold goes straight back on sale.';}
 chooser.addEventListener('change',apply);apply();
}
