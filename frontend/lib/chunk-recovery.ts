/**
 * Loads a script or style of the app again when the network drops it.
 *
 * Turbopack remembers a chunk's first failure for the life of the page, so
 * calling `import()` again never works. This runs before any chunk, hides the
 * failure from Turbopack and adds the same tag again; the import that waits
 * for it then simply finishes. After three tries it asks the visitor, in plain
 * DOM because React itself may be what failed to load. If their retry fails
 * too, the file is gone (the Router was upgraded), so the next one reloads.
 *
 * Plain ES5: it is inlined in the head of every page.
 */
export const CHUNK_RECOVERY_SCRIPT = `(function(){
var waiting={},tries={},box=null;
function add(url){var old=waiting[url];if(!old)return;delete waiting[url];
var tag=document.createElement(old.tagName);if(old.rel){tag.rel=old.rel;tag.href=old.getAttribute("href")}else{tag.src=old.getAttribute("src")}
tag.onerror=old.onerror;tag.onload=function(e){tries[url]=0;if(old.onload)old.onload.call(tag,e);hide()};document.head.appendChild(tag)}
function all(){Object.keys(waiting).forEach(add)}
function hide(){if(box&&!Object.keys(waiting).length){box.remove();box=null}}
function show(){if(box||!document.body)return;var zh=document.documentElement.lang==="zh-CN";
box=document.createElement("div");box.setAttribute("role","alert");box.className="chunk-recovery";box.setAttribute("data-react-aria-top-layer","true");box.textContent=zh?"网络不稳定，部分内容没有加载出来。":"Part of the page didn’t load. Check your connection.";
var b=document.createElement("button");b.type="button";b.textContent=zh?"重试":"Retry";
b.onclick=function(){if(navigator.onLine&&Object.keys(waiting).some(function(u){return tries[u]>4}))return location.reload();box.remove();box=null;all()};box.appendChild(b);document.body.appendChild(box)}
addEventListener("error",function(e){var tag=e.target,url=tag&&(tag.tagName==="SCRIPT"?tag.src:tag.tagName==="LINK"&&tag.rel==="stylesheet"?tag.href:"");
if(!url||url.indexOf("/_next/static/")<0)return;e.stopImmediatePropagation();waiting[url]=tag;var n=tries[url]=(tries[url]||0)+1;
if(n<=3)setTimeout(function(){add(url)},[1000,2000,4000][n-1]);else show()},true);
addEventListener("online",all)})();`;
