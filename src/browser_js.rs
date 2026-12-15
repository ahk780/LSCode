//! The small library LS Code puts into a page to read it and to find its way around it.
//!
//! It is sent along with every call (it defines itself once per page), so nothing has to be
//! installed in the browser. What it gives:
//!
//!   - `read`: the things on the page a person can act on (links, buttons, fields, tabs...) plus the
//!     headings, messages and dialogs that tell them where they are; each thing gets a number that
//!     stays the same for as long as the thing is on the page, however often the page is read;
//!   - `point`, `focus`, `pick`, `info`, `text`: the parts of an action that need the page itself;
//!   - `state`: whether the page has stopped loading and changing.
//!
//! Open shadow roots and frames from the same site are read through. A frame from another site is
//! listed with its address. A password field never gives up its value.

pub const LIB: &str = r##"(()=>{if(window.__lsc)return;
const L=window.__lsc={n:0,ids:new WeakMap(),els:new Map(),mut:performance.now(),doc:Math.random().toString(36).slice(2,10)};
try{new MutationObserver(()=>{L.mut=performance.now()}).observe(document,{subtree:true,childList:true,characterData:true})}catch(e){}
const clip=(s,n)=>{s=(s||'').replace(/\s+/g,' ').trim();return s.length>n?s.slice(0,n-1)+'…':s};
L.id=e=>{let i=L.ids.get(e);if(!i){i=++L.n;L.ids.set(e,i);L.els.set(i,new WeakRef(e));if(L.els.size>2000){for(const[k,r]of L.els){const x=r.deref();if(!x||!x.isConnected)L.els.delete(k)}}}return i};
L.el=i=>{const r=L.els.get(i),e=r&&r.deref();return e&&e.isConnected?e:null};
const ROLES=new Set(['button','link','tab','menuitem','menuitemcheckbox','menuitemradio','checkbox','radio','switch','option','combobox','textbox','searchbox','slider','spinbutton','treeitem']);
const FIELD=/^(textbox|select|checkbox|radio|file|switch|combobox|searchbox|slider|spinbutton|button|link)/;
const vis=e=>{const r=e.getBoundingClientRect();if(r.width<1||r.height<1)return null;if(e.checkVisibility)return e.checkVisibility({checkOpacity:true,checkVisibilityCSS:true})?r:null;const s=getComputedStyle(e);return s.display!=='none'&&s.visibility!=='hidden'?r:null};
const kind=e=>{const t=e.tagName,role=e.getAttribute('role');
if(role&&ROLES.has(role))return role;
if(t==='A')return e.hasAttribute('href')?'link':null;
if(t==='BUTTON'||t==='SUMMARY')return 'button';
if(t==='INPUT'){const ty=(e.type||'text').toLowerCase();if(ty==='hidden')return null;if(ty==='submit'||ty==='button'||ty==='reset'||ty==='image')return 'button';if(ty==='checkbox'||ty==='radio'||ty==='file')return ty;return ty==='text'?'textbox':'textbox:'+ty}
if(t==='SELECT')return 'select';if(t==='TEXTAREA')return 'textbox';
if(e.isContentEditable&&(!e.parentElement||!e.parentElement.isContentEditable))return 'textbox';
if(e.hasAttribute('onclick')||(e.hasAttribute('tabindex')&&e.tabIndex>=0))return 'clickable';
return null};
const labTxt=n=>{let s='';for(const c of n.childNodes){if(c.nodeType===3)s+=c.nodeValue;else if(c.nodeType===1&&!/^(SELECT|INPUT|TEXTAREA|BUTTON)$/.test(c.tagName))s+=labTxt(c)}return s};
const label=e=>{let s=e.getAttribute('aria-label');if(s&&s.trim())return s;
const by=e.getAttribute('aria-labelledby');if(by){s=by.split(/\s+/).map(i=>{const x=e.ownerDocument.getElementById(i);return x?x.innerText:''}).join(' ');if(s.trim())return s}
const t=e.tagName;
if(t==='INPUT'||t==='SELECT'||t==='TEXTAREA'){if(t==='INPUT'&&/^(submit|button|reset)$/i.test(e.type))return e.value||e.type;if(t==='INPUT'&&/^image$/i.test(e.type))return e.alt||e.value||e.title||e.getAttribute('name')||e.id||'';if(e.labels&&e.labels.length){const lt=labTxt(e.labels[0]);if(lt.trim())return lt}return e.placeholder||e.getAttribute('name')||e.title||e.id||''}
s=e.innerText;if(s&&s.trim())return s;
const im=e.querySelector('img[alt],svg title');if(im){s=im.getAttribute('alt')||im.textContent;if(s&&s.trim())return s}
return e.title||e.getAttribute('data-testid')||e.getAttribute('name')||e.id||''};
const flags=e=>{const f=[];if(e.disabled||e.getAttribute('aria-disabled')==='true')f.push('disabled');
if(e.checked===true||e.getAttribute('aria-checked')==='true')f.push('checked');
const x=e.getAttribute('aria-expanded');if(x==='true')f.push('expanded');else if(x==='false')f.push('collapsed');
if(e.getAttribute('aria-selected')==='true'||e.getAttribute('aria-current'))f.push('selected');
if(e.required)f.push('required');if(e.getAttribute('aria-invalid')==='true')f.push('invalid');
if(e.readOnly)f.push('read-only');
return f.length?' ('+f.join(', ')+')':''};
const value=e=>{const t=e.tagName;if(t==='INPUT'){const ty=(e.type||'').toLowerCase();if(/^(checkbox|radio|submit|button|reset|image)$/.test(ty))return '';if(ty==='file')return e.files&&e.files.length?' = '+e.files.length+' file(s) chosen':' = no file chosen';if(ty==='password')return e.value?' = (filled in, hidden)':' = ""';return ' = '+JSON.stringify(clip(e.value,80))}
if(t==='TEXTAREA')return ' = '+JSON.stringify(clip(e.value,80));
if(t==='SELECT'){const o=e.selectedOptions[0];return ' = '+JSON.stringify(clip(o?o.text:'',60))+' ('+e.options.length+' options)'}
if(e.isContentEditable)return ' = '+JSON.stringify(clip(e.innerText,80));return ''};
L.read=opt=>{opt=opt||{};const out=[],sy=scrollY;let budget=3000;
const visit=(e,inside,depth,pPtr,fTop)=>{if(depth>250)return;const t=e.tagName;
if(t==='SCRIPT'||t==='STYLE'||t==='NOSCRIPT'||t==='TEMPLATE'||t==='HEAD')return;
let k=kind(e),here=inside,myPtr=null,r;
if(inside&&k&&!FIELD.test(k))k=null;
if(!k&&!inside&&budget>0&&/^(DIV|SPAN|LI|IMG|svg|TD|TR|P|I|LABEL|SECTION|ARTICLE)$/.test(t)){budget--;
myPtr=getComputedStyle(e).cursor==='pointer';
if(myPtr&&(pPtr===null?(!e.parentElement||getComputedStyle(e.parentElement).cursor!=='pointer'):!pPtr))k='clickable'}
if(k){if(r=vis(e)){const n=clip(label(e),80);if(n||k!=='clickable'){const i=L.id(e);out.push({y:r.top+fTop+sy,i,k,n,s:'['+i+'] '+k+' '+JSON.stringify(n)+value(e)+flags(e)})}}
if(k==='link'||k==='button'||k==='clickable'||k==='tab'||k==='menuitem'||k==='option')here=true}
else if(/^H[1-3]$/.test(t)){if(r=vis(e)){const n=clip(e.innerText,100);if(n)out.push({y:r.top+fTop+sy,h:1,s:t.toLowerCase()+' '+JSON.stringify(n)})}}
else{const role=e.getAttribute('role');
if((role==='alert'||role==='status'||e.getAttribute('aria-live')==='assertive')&&(r=vis(e))){const n=clip(e.innerText,200);if(n)out.push({y:r.top+fTop+sy,h:1,s:'message '+JSON.stringify(n)})}
else if(((t==='DIALOG'&&e.open)||role==='dialog'||role==='alertdialog'||e.getAttribute('aria-modal')==='true')&&(r=vis(e))){const hd=e.querySelector('h1,h2,h3,[role=heading]');out.push({y:r.top+fTop+sy,h:1,s:'dialog '+JSON.stringify(clip(e.getAttribute('aria-label')||(hd?hd.innerText:''),80))+' (open; what follows is inside it)'})}}
for(const c of e.children)visit(c,here,depth+1,myPtr,fTop);
if(e.shadowRoot)for(const c of e.shadowRoot.children)visit(c,here,depth+1,null,fTop);
if(t==='IFRAME'||t==='FRAME'){let d=null;try{d=e.contentDocument}catch(x){}
if(d&&d.documentElement)visit(d.documentElement,false,depth+1,null,fTop+e.getBoundingClientRect().top);
else if(r=vis(e))out.push({y:r.top+fTop+sy,s:'frame '+JSON.stringify(clip(e.title||e.name||'',40))+' from another site: '+clip(e.src||'',120)+' (open that address in a tab to work in it)'})}};
if(document.documentElement)visit(document.documentElement,false,0,false,0);
L.items=out;const cap=opt.all?2000:300;let more=0,lines=out;
if(out.length>cap){const a=sy-innerHeight,b=sy+3*innerHeight;lines=out.filter(o=>o.h||(o.y>=a&&o.y<=b));if(lines.length>cap)lines=lines.slice(0,cap);more=out.length-lines.length}
const max=Math.max(0,(document.documentElement?document.documentElement.scrollHeight:0)-innerHeight);
return{title:clip(document.title,120),url:location.href,doc:L.doc,lines:lines.map(o=>o.s),more,at:Math.round(sy),max:Math.round(max)}};
const deepAt=(doc,x,y)=>{let e=doc.elementFromPoint(x,y);while(e&&e.shadowRoot){const i=e.shadowRoot.elementFromPoint(x,y);if(!i||i===e)break;e=i}return e};
const within=(a,b)=>{for(let n=b;n;n=n.parentNode||n.host){if(n===a)return true}return false};
L.point=i=>{const e=L.el(i);if(!e)return{gone:true};
e.scrollIntoView({block:'center',inline:'center',behavior:'instant'});
let r=e.getBoundingClientRect();const rs=e.getClientRects();if(rs.length&&(e.tagName==='A'||e.tagName==='SPAN'))r=rs[0];
if(r.width<1||r.height<1)return{hidden:true};
let x=r.left+r.width/2,y=r.top+r.height/2;
x=Math.min(Math.max(x,1),e.ownerDocument.defaultView.innerWidth-2);y=Math.min(Math.max(y,1),e.ownerDocument.defaultView.innerHeight-2);
const hit=deepAt(e.ownerDocument,x,y);
let ok=!!hit&&(within(e,hit)||within(hit,e));
if(!ok&&hit&&e.labels){for(const l of e.labels)if(within(l,hit))ok=true}
const cover=ok||!hit?'':hit.tagName.toLowerCase()+(hit.id?'#'+hit.id:'')+' '+JSON.stringify(clip(hit.innerText||hit.getAttribute('aria-label')||'',40));
let w=e.ownerDocument.defaultView;try{while(w&&w.frameElement){const f=w.frameElement.getBoundingClientRect();x+=f.left;y+=f.top;w=w.parent}}catch(z){}
return{x,y,ok,cover,disabled:!!(e.disabled||e.getAttribute('aria-disabled')==='true'),file:e.tagName==='INPUT'&&e.type==='file'}};
L.poke=i=>{const e=L.el(i);if(!e)return{gone:true};e.click();return{ok:true}};
L.focus=(i,clear)=>{const e=L.el(i);if(!e)return{gone:true};
if(e.disabled||e.readOnly)return{locked:true};
e.scrollIntoView({block:'center',behavior:'instant'});e.focus();
const a=e.ownerDocument.activeElement;if(a!==e&&!within(e,a)&&!(e.shadowRoot&&e.shadowRoot.activeElement))return{nofocus:true};
const editable=e.isContentEditable||e.tagName==='INPUT'||e.tagName==='TEXTAREA';
if(!editable)return{notfield:true};
if(clear){if(e.isContentEditable){const g=document.createRange();g.selectNodeContents(e);const s=getSelection();s.removeAllRanges();s.addRange(g)}else{try{e.select()}catch(x){}}}
else if(typeof e.setSelectionRange==='function'){try{e.setSelectionRange(e.value.length,e.value.length)}catch(x){}}
return{ok:true,had:!!(e.isContentEditable?e.innerText.trim():e.value)}};
L.val=i=>{const e=L.el(i);if(!e)return null;if(e.tagName==='INPUT'&&e.type==='password')return e.value?'(filled in, hidden)':'';return e.isContentEditable?e.innerText:(e.value===undefined?'':String(e.value))};
L.pick=(i,want)=>{const e=L.el(i);if(!e)return{gone:true};if(e.tagName!=='SELECT')return{notselect:true};
const w=String(want).trim().toLowerCase(),os=[...e.options];
const o=os.find(o=>o.text.trim().toLowerCase()===w||o.value.toLowerCase()===w)||os.find(o=>o.text.toLowerCase().includes(w));
if(!o)return{none:os.slice(0,60).map(o=>o.text.trim())};
if(o.disabled)return{off:true};
e.value=o.value;e.dispatchEvent(new Event('input',{bubbles:true}));e.dispatchEvent(new Event('change',{bubbles:true}));return{ok:o.text.trim()}};
L.info=i=>{const e=L.el(i);if(!e)return{gone:true};const a={};for(const x of e.attributes){if(x.name==='value'&&e.type==='password')continue;a[x.name]=clip(x.value,300)}
if(e.tagName==='A')a.href=e.href;const r=e.getBoundingClientRect();
let html=e.outerHTML||'';if(e.tagName==='INPUT'&&e.type==='password')html='';
return{tag:e.tagName.toLowerCase(),attrs:a,text:clip(e.innerText||'',600),html:html.length>1500?html.slice(0,1500)+'…':html,box:[Math.round(r.left),Math.round(r.top),Math.round(r.width),Math.round(r.height)],options:e.tagName==='SELECT'?[...e.options].slice(0,80).map(o=>o.text.trim()):undefined}};
L.text=o=>{o=o||{};let e=o.ref?L.el(o.ref):null;if(o.ref&&!e)return{gone:true};
if(!e){e=document.querySelector('main,[role=main],article');if(!e||(e.innerText||'').trim().length<200)e=document.body}
if(!e)return{total:0,text:''};
const s=(e.innerText||'').replace(/[ \t]+\n/g,'\n').replace(/\n{3,}/g,'\n\n').trim();
if(o.find){const q=String(o.find).toLowerCase(),ls=s.split('\n'),hit=[];ls.forEach((l,i)=>{if(l.toLowerCase().includes(q))hit.push(i)});
const keep=new Set();hit.slice(0,25).forEach(i=>{for(let j=Math.max(0,i-2);j<=Math.min(ls.length-1,i+2);j++)keep.add(j)});
return{total:s.length,hits:hit.length,text:[...keep].sort((a,b)=>a-b).map(i=>ls[i]).join('\n')}}
const from=Math.max(0,o.from|0),max=o.max||6000;return{total:s.length,from,text:s.slice(from,from+max)}};
L.has=t=>{const b=document.body;if(!b)return false;const q=String(t).toLowerCase(),tc=(b.textContent||'').toLowerCase();if(!q.split(/\s+/).every(w=>!w||tc.includes(w)))return false;return(b.innerText||'').toLowerCase().includes(q)};
// Where a thing is, brought into view first: x, y, width and height in CSS pixels from the top left corner of the
// whole page (through frames of the same site), which is what a picture is cut from (Page.captureScreenshot's clip),
// not from the corner of the window as getBoundingClientRect counts; then whether all of it is on the screen now.
L.box=i=>{const e=L.el(i);if(!e)return null;e.scrollIntoView({block:'center',behavior:'instant'});const r=e.getBoundingClientRect();
let x=r.left,y=r.top,w=e.ownerDocument.defaultView;
try{while(w&&w.frameElement){const f=w.frameElement,b=f.getBoundingClientRect(),c=f.ownerDocument.defaultView.getComputedStyle(f);x+=b.left+f.clientLeft+(parseFloat(c.paddingLeft)||0);y+=b.top+f.clientTop+(parseFloat(c.paddingTop)||0);w=w.parent}}catch(z){}
const v=window.visualViewport,vx=v?v.offsetLeft:0,vy=v?v.offsetTop:0,vw=v?v.width:innerWidth,vh=v?v.height:innerHeight;
return[x+scrollX,y+scrollY,r.width,r.height,x>=vx&&y>=vy&&x+r.width<=vx+vw&&y+r.height<=vy+vh]};
L.find=(want,kind)=>{L.read({all:true});const w=String(want).replace(/\s+/g,' ').trim().toLowerCase();if(!w)return{none:true};
let c=L.items.filter(o=>o.i&&(!kind||o.k.startsWith(kind)));
const exact=c.filter(o=>o.n.toLowerCase()===w);
c=exact.length?exact:c.filter(o=>o.n.toLowerCase().includes(w));
if(c.length===1)return{id:c[0].i,line:c[0].s};
if(!c.length)return{none:true};
// Several things carry the name: a field is what "type" means, a button or link what "click" means.
return{many:c.slice(0,12).map(o=>o.s)}};
L.state=()=>[document.readyState,Math.round(performance.now()-L.mut),location.href,L.doc,document.title];
// What has the keyboard: the focused thing, looked for inside open shadow roots and frames from the same site.
// A frame from another site cannot be looked into, so the frame itself is what comes back.
const deepActive=()=>{let a=document.activeElement;for(let d=0;a&&d<20;d++){let n=null;try{n=a.shadowRoot?a.shadowRoot.activeElement:(a.tagName==='IFRAME'||a.tagName==='FRAME')&&a.contentDocument?a.contentDocument.activeElement:null}catch(x){}if(!n||n===a)break;a=n}return a};
// What a thing is, for deciding whether acting on it needs the user's yes: a password, payment or one-time-code field
// (by its type, its autocomplete tokens, or its words and label), a button by its words (anything a click presses, a
// plain div too), and for a field in a form the words of the form's default button, which Enter in the field presses
// (HTML implicit submission). With no id: what has the keyboard.
L.sense=(id)=>{const e=id==null?deepActive():L.el(id);if(!e||!e.tagName)return null;const a=(n)=>(e.getAttribute&&e.getAttribute(n)||'');
const t=a('type').toLowerCase(),ac=' '+a('autocomplete').toLowerCase()+' ',tag=e.tagName.toLowerCase(),role=a('role').toLowerCase(),lab=clip(label(e),80);
const field=tag==='textarea'||!!e.isContentEditable||(tag==='input'&&!/^(submit|button|reset|image|checkbox|radio|file|hidden|range|color)$/.test(t));
const nm=((e.name||'')+' '+(e.id||'')+' '+a('placeholder')+' '+a('aria-label')+(field?' '+lab:'')).toLowerCase();
let button=tag==='button'||tag==='a'||(tag==='input'&&/^(submit|button|image)$/.test(t))||/^(button|link|menuitem)$/.test(role);
if(!button&&!field&&!/^(body|html|iframe|frame|select)$/.test(tag)){try{button=kind(e)==='clickable'||(e.ownerDocument.defaultView||window).getComputedStyle(e).cursor==='pointer'}catch(x){}}
let sub='';const f=tag==='input'&&!/^(submit|button|reset|image|file|hidden)$/.test(t)?e.form:null;
if(f){const d=[...f.elements].find(x=>x.tagName==='BUTTON'?x.type==='submit':x.tagName==='INPUT'&&/^(submit|image)$/i.test(x.type));if(d)sub=clip(label(d),80)}
return{pw:t==='password'||/\s(?:current|new)-password\s/.test(ac)||(field&&/pass.?word|passwd/.test(nm)),
card:/\scc-/.test(ac)||/card.?number|cardnumber|\bcvv\b|\bcvc\b|security.?code|\biban\b|routing.?number|account.?number/.test(nm),
otp:/\sone-time-code\s/.test(ac)||(field&&/(?:^|[^a-z0-9])(?:otp|totp|2fa|mfa)(?:[^a-z]|$)|otp.?code|one.?time.?(?:code|pass)|verif(?:y|ication).?code|two.?factor|2.?step|auth(?:entication|enticator)?.?code|passcode|sms.?code/.test(nm)),
button,field,frame:id==null&&/^(iframe|frame)$/.test(tag),label:lab,sub,host:location.hostname,proto:location.protocol}};
// What a field holds after typing: the field itself, or whatever now has the keyboard (some pages swap the field for another).
L.held=(id)=>{const v=L.val(id);if(v&&String(v).trim())return v;const f=document.activeElement;return f&&('value' in f)&&f.value?String(f.value):v};
})();"##;

/// The pointer a person sees while the AI works in a tab they are looking at: an arrow in the AI's
/// colour with its name beside it, which glides to what is clicked, marks the click, and lets the
/// page scroll smoothly instead of jumping.
///
/// It is for the person watching and nothing else. The page is never told about the journey: it
/// gets the mouse where the click happens, exactly as without the pointer, so nothing on the way
/// (a menu that opens when the mouse passes over it) can get between the AI and what it clicks.
/// The pointer cannot be clicked or read: clicks pass through it, and the page reading above does
/// not see it.
///
/// It is built from single elements and set through their style objects, never from a piece of
/// HTML or a style sheet, so pages that forbid those (a strict content policy, trusted types)
/// still show it. It sits in the browser's top layer when there is one, above a dialog the page
/// opens. It dims when the AI has not moved for a while and takes itself away after two minutes
/// with no word from LS Code, so a page is never left with a pointer nobody is holding.
///
/// Sent only with the calls that move it, not with every call like the library above.
pub const POINTER: &str = r##"(()=>{if(window.__lsp)return;
const P={x:0,y:0,has:false,presses:0,glides:0};
try{Object.defineProperty(window,'__lsp',{value:P,configurable:true})}catch(e){window.__lsp=P}
const NS='http://www.w3.org/2000/svg';
// The next drawn frame, or 70 ms when none is drawn.
const frame=()=>new Promise(r=>{let d=0;requestAnimationFrame(()=>{d=1;r()});setTimeout(()=>{d||r()},70)});
const lum=c=>{const n=parseInt(c.slice(1),16),f=v=>{v/=255;return v<=.03928?v/12.92:Math.pow((v+.055)/1.055,2.4)};return .2126*f(n>>16&255)+.7152*f(n>>8&255)+.0722*f(n&255)};
const mk=(t,css,svg)=>{const e=svg?document.createElementNS(NS,t):document.createElement(t);if(css)e.style.cssText=css;return e};
const at=(x,y)=>'translate('+x+'px,'+y+'px)';
P.make=o=>{const c=/^#[0-9a-f]{6}$/i.test(o.colour||'')?o.colour:'#f0a63a',name=String(o.name||'LS Code').replace(/\s+/g,' ').trim().slice(0,24)||'LS Code';
if(P.host&&P.host.isConnected&&P.name===name&&P.colour===c)return P.host;
if(P.host)P.host.remove();
const root=document.documentElement;if(!root)return null;
let h,s;try{h=mk('ls-pointer','all:initial!important;position:fixed!important;left:0!important;top:0!important;right:auto!important;bottom:auto!important;width:0!important;height:0!important;margin:0!important;padding:0!important;border:0!important;background:none!important;overflow:visible!important;pointer-events:none!important;z-index:2147483647!important;display:block!important');
h.setAttribute('aria-hidden','true');s=h.attachShadow({mode:'closed'})}catch(e){return null}
const w=mk('div','position:fixed;left:0;top:0;width:0;height:0;pointer-events:none;opacity:1;transition:opacity .5s;will-change:transform');
const ring=mk('div','position:absolute;left:-16px;top:-16px;width:32px;height:32px;border-radius:50%;box-sizing:border-box;border:2px solid '+c+';background:'+c+'2e;opacity:0;pointer-events:none');
const arrow=mk('svg','position:absolute;left:-4px;top:-3px;overflow:visible;filter:drop-shadow(0 1px 2px rgba(0,0,0,.42));transform-origin:4px 3px;pointer-events:none',1);
arrow.setAttribute('width','22');arrow.setAttribute('height','26');arrow.setAttribute('viewBox','0 0 22 26');
const path=mk('path','',1);path.setAttribute('d','M4 3 L4 20.4 L8.8 15.9 L11.9 23 L15 21.6 L11.9 14.7 L18.5 14.4 Z');
path.setAttribute('fill',c);path.setAttribute('stroke','#fff');path.setAttribute('stroke-width','1.6');path.setAttribute('stroke-linejoin','round');
arrow.appendChild(path);
const l=lum(c),tag=mk('div','position:absolute;left:17px;top:21px;padding:2px 7px 3px;border-radius:8px;font:600 11px/1.3 system-ui,-apple-system,"Segoe UI",Roboto,Helvetica,Arial,sans-serif;letter-spacing:.1px;white-space:nowrap;color:'+(1.05/(l+.05)>=(l+.05)/.058?'#fff':'#1a1024')+';background:'+c+';box-shadow:0 1px 3px rgba(0,0,0,.3);pointer-events:none');
tag.textContent=name;
w.append(ring,arrow,tag);s.appendChild(w);
try{h.popover='manual'}catch(e){}
root.appendChild(h);
Object.assign(P,{host:h,w,ring,arrow,tag,name,colour:c});
if(P.has)w.style.transform=at(P.x,P.y);
return h};
// Above whatever the page has put in the top layer since (a dialog, a menu).
P.lift=()=>{const h=P.host;try{if(h&&h.showPopover){if(h.matches(':popover-open'))h.hidePopover();h.showPopover()}}catch(e){}};
P.wake=()=>{clearTimeout(P.dimmer);clearTimeout(P.leaver);if(P.w)P.w.style.opacity='1';
P.dimmer=setTimeout(()=>{if(P.w)P.w.style.opacity='.5'},6000);P.leaver=setTimeout(()=>P.gone(),120000)};
P.press=()=>{P.presses++;try{P.ring.animate([{transform:'scale(.3)',opacity:.85},{transform:'scale(1.2)',opacity:0}],{duration:420,easing:'cubic-bezier(.2,.6,.3,1)'});
P.arrow.animate([{transform:'scale(1)'},{transform:'scale(.8)'},{transform:'scale(1)'}],{duration:200,easing:'ease-out'})}catch(e){}};
// Takes the pointer to a place and gives back once it is there. `from` is where LS Code last had it,
// for a page that is new since then; with neither, it starts a little right of the middle.
P.move=async o=>{if(!P.make(o))return{no:true};
const cx=v=>Math.min(Math.max(v,0),Math.max(0,innerWidth-1)),cy=v=>Math.min(Math.max(v,0),Math.max(0,innerHeight-1));
if(o.from){P.x=cx(o.from[0]);P.y=cy(o.from[1]);P.has=true}else if(!P.has){P.x=Math.round(innerWidth*.68);P.y=Math.round(innerHeight*.56);P.has=true}
const x=cx(o.x),y=cy(o.y),w=P.w;
w.style.transform=at(P.x,P.y);P.lift();P.wake();
const d=Math.hypot(x-P.x,y-P.y),ms=d<1.5?0:Math.round(Math.min(520,Math.max(130,110+d*.42)));
if(ms){P.glides++;let a=null;try{a=w.animate([{transform:at(P.x,P.y)},{transform:at(x,y)}],{duration:ms,easing:'cubic-bezier(.3,.05,.2,1)',fill:'forwards'})}catch(e){}
await Promise.race([a?a.finished.catch(()=>{}):Promise.resolve(),new Promise(r=>setTimeout(r,ms+90))]);
w.style.transform=at(x,y);try{a&&a.cancel()}catch(e){}}
else w.style.transform=at(x,y);
P.x=x;P.y=y;
// The name goes to the other side near the right edge, so it is never cut off.
const wide=P.tag.offsetWidth||60;if(x+20+wide>innerWidth){P.tag.style.left='auto';P.tag.style.right='8px'}else{P.tag.style.left='17px';P.tag.style.right='auto'}
if(o.press)P.press();
return{ok:true,ms}};
// Everything that can scroll between a thing and the window, through shadow roots and frames of the same site.
const chain=e=>{const out=[];let n=e;try{while(n){const p=n.parentElement||(n.getRootNode&&n.getRootNode().host)||null;
if(p){out.push(p);n=p;continue}
const d=n.ownerDocument||document,se=d.scrollingElement;if(se&&!out.includes(se))out.push(se);
n=d.defaultView&&d.defaultView.frameElement||null;if(n)out.push(n)}}catch(x){}return out};
// Moves what scrolls from where it is to where it should be, in small steps that a person sees as
// one smooth movement. Each entry is [the thing, left and top now, left and top to end at].
//
// The browser's own smooth scrolling is not used. It keeps running after it has been asked for,
// and a jump made meanwhile does not always stop it, so the page could still be moving when the
// click that follows is aimed. These steps are jumps the page is told to make, one after another:
// when the last is made the page is where it should be and nothing is left running.
const slide=async moves=>{const far=Math.max(0,...moves.map(m=>Math.hypot(m[3]-m[1],m[4]-m[2])));if(far<1.5)return 0;
const ms=Math.round(Math.min(600,Math.max(220,180+far*.25))),t0=performance.now();
for(;;){const k=Math.min(1,(performance.now()-t0)/ms),e=k<.5?4*k*k*k:1-Math.pow(-2*k+2,3)/2;
for(const m of moves){try{m[0].scrollTo({left:m[1]+(m[3]-m[1])*e,top:m[2]+(m[4]-m[2])*e,behavior:'instant'})}catch(x){}}
if(k>=1)break;await frame()}
return ms};
// Brings a thing to where a click will want it (the middle of the view), smoothly. It first looks
// where that is by jumping there, which is undone before anything is drawn, so nobody sees it and
// a thing that is already in place costs no time at all.
P.aim=async n=>{const L=window.__lsc,e=L&&L.el(n);if(!e)return{gone:true};
const was=chain(e).map(a=>[a,a.scrollLeft,a.scrollTop]);
e.scrollIntoView({block:'center',inline:'center',behavior:'instant'});
const moves=was.map(([a,l,t])=>[a,l,t,a.scrollLeft,a.scrollTop]).filter(m=>Math.abs(m[3]-m[1])>1||Math.abs(m[4]-m[2])>1);
if(!moves.length)return{ok:true,ms:0};
P.wake();return{ok:true,ms:await slide(moves)}};
// Scrolls the page smoothly by most of a screen, or to its top or bottom, and ends exactly where the jump would have.
P.scroll=async to=>{const s=document.scrollingElement||document.documentElement;if(!s)return{no:true};
const x0=s.scrollLeft,y0=s.scrollTop,max=Math.max(0,s.scrollHeight-innerHeight);
const y1=to==='top'?0:to==='bottom'?max:Math.min(max,Math.max(0,y0+(to==='up'?-1:1)*innerHeight*.85));
P.wake();const ms=await slide([[s,x0,y0,x0,y1]]);
s.scrollTo({left:x0,top:y1,behavior:'instant'});
return{ok:true,ms,from:Math.round(y0),to:Math.round(s.scrollTop)}};
// Out of a picture the AI takes of the page, and back afterwards.
P.hide=async on=>{if(!P.w||!P.host||!P.host.isConnected)return false;P.w.style.visibility=on?'hidden':'visible';if(on){await frame();await frame();}return true};
P.gone=()=>{clearTimeout(P.dimmer);clearTimeout(P.leaver);if(P.host)P.host.remove();P.host=P.w=P.ring=P.arrow=P.tag=null;return true};
// What a test may ask about it.
P.state=()=>{const on=!!(P.host&&P.host.isConnected);let tip=null,top=false,seen=null,tag=null;
if(on){const r=P.arrow.getBoundingClientRect();tip=[Math.round(r.left+4),Math.round(r.top+3)];try{top=P.host.matches(':popover-open')}catch(e){}
seen=P.w.style.visibility!=='hidden';const t=P.tag.getBoundingClientRect();tag=[Math.round(t.left),Math.round(t.right)]}
return{on,x:P.x,y:P.y,tip,top,seen,tag,name:P.name||null,colour:P.colour||null,presses:P.presses,glides:P.glides,opacity:on?P.w.style.opacity:null}};
})();"##;
