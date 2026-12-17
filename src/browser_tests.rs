//! The browser engine against a real browser: a page with the things that trip browser agents up
//! (a button that is a plain div, a shadow root, a frame, a box the page puts up, a link that
//! opens a new tab, a field hidden under something else, content that arrives late), driven the
//! way the model drives it. Skipped on a computer with no Chrome, Edge or Chromium.

use serde_json::{Value, json};

use crate::browser::{Browser, parse_steps, start_own};

const PAGE: &str = r##"<!doctype html><html><head><title>Shop test</title><style>
body{font-family:sans-serif;margin:20px}.card{cursor:pointer;padding:10px;border:1px solid #999;width:200px}
#cover{position:absolute;left:20px;top:420px;width:300px;height:60px;background:rgba(0,0,0,.2)}
#under{position:absolute;left:30px;top:430px}
</style></head><body>
<h1>Shop</h1>
<nav><a href="#about">About us</a> <a id="newtab" href="about:blank" target="_blank">Open help</a></nav>
<form id="f" onsubmit="event.preventDefault();document.getElementById('out').textContent='Searched for '+document.getElementById('q').value">
<label for="q">Search products</label><input id="q" name="q">
<label>Password <input type="password" id="pw" value="hunter2-secret"></label>
<label>Country <select id="c"><option>Pakistan</option><option>Norway</option><option>Canada</option></select></label>
<input type="checkbox" id="news"><label for="news">Send me news</label>
<input type="file" id="file">
<button type="submit">Search</button>
</form>
<div class="card" onclick="">Plain div card</div>
<div class="card" id="late">Load more</div>
<button id="boom" onclick="alert('Stock is low')">Check stock</button>
<button id="gone" onclick="this.remove()">Remove me</button>
<button disabled>Cannot press</button>
<p id="out" role="status"></p>
<div id="host"></div>
<iframe id="fr" srcdoc="<button onclick=&quot;parent.document.getElementById('out').textContent='Frame button pressed'&quot;>Inside frame</button>" width="300" height="60"></iframe>
<button id="under" onclick="document.getElementById('out').textContent='Covered button pressed'">Under cover</button><div id="cover"></div>
<script>
document.getElementById('late').addEventListener('click',()=>setTimeout(()=>{const b=document.createElement('button');b.textContent='Late item';b.onclick=()=>console.error('late item failed: code 42');document.body.appendChild(b)},400));
const sr=document.getElementById('host').attachShadow({mode:'open'});sr.innerHTML='<button>Shadow button</button>';
sr.querySelector('button').onclick=()=>{document.getElementById('out').textContent='Shadow button pressed'};
document.querySelectorAll('.card')[0].addEventListener('click',()=>{document.getElementById('out').textContent='Card pressed'});
</script>
<div style="height:1500px"></div><a href="#top">Bottom link</a>
</body></html>"##;

async fn run(b: &mut Browser, steps: Value) -> (bool, String) {
    let steps = parse_steps(&steps).expect("valid steps");
    let home = crate::settings::home_dir();
    let (ok, text, _) = b.run(&steps, &home).await;
    println!("--- {}\n{text}\n", if ok { "ok" } else { "FAILED" });
    (ok, text)
}

/// The number shown for the line that contains `what`.
fn number(page: &str, what: &str) -> u64 {
    let line = page.lines().find(|l| l.contains(what) && l.trim_start().trim_start_matches(['+', '~', '-', ' ']).starts_with('[')).unwrap_or_else(|| panic!("no line with {what:?} in:\n{page}"));
    line[line.find('[').unwrap() + 1..line.find(']').unwrap()].parse().unwrap()
}

#[tokio::test]
async fn the_browser_engine_works_a_real_page_the_way_the_model_does() {
    if crate::design_render::find_browser().is_none() {
        eprintln!("skipped: no browser on this computer");
        return;
    }
    let home = std::env::temp_dir().join(format!("lscode-browser-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(home.clone()));
    // The test must not be seen: no window.
    unsafe { std::env::set_var("LSCODE_BROWSER_HEADLESS", "1") };
    let page = home.join("shop.html");
    std::fs::write(&page, PAGE).unwrap();
    let upload = home.join("photo.txt");
    std::fs::write(&upload, "a file").unwrap();
    let url = format!("file:///{}", page.to_string_lossy().replace('\\', "/").trim_start_matches('/'));

    let (endpoint, child) = start_own().await.expect("the browser starts");
    let mut b = Browser::connect(&endpoint, true, child).await.expect("it connects");
    assert!(b.own && b.product.starts_with("LS Code's browser"), "{}", b.product);

    // Opening gives the page as a short list of what can be acted on.
    let began = std::time::Instant::now();
    let (ok, first) = run(&mut b, json!({ "steps": [{ "do": "open", "url": url }] })).await;
    assert!(ok, "{first}");
    println!("open + read took {:?}", began.elapsed());
    for want in ["Shop test", "h1 \"Shop\"", "link \"About us\"", "textbox \"Search products\" = \"\"", "select \"Country\" = \"Pakistan\" (3 options)", "checkbox \"Send me news\"", "button \"Search\"", "clickable \"Plain div card\"", "button \"Cannot press\" (disabled)", "button \"Shadow button\"", "button \"Inside frame\"", "link \"Bottom link\""] {
        assert!(first.contains(want), "the reading lacks {want:?}:\n{first}");
    }
    // A password never leaves the page.
    assert!(first.contains("(filled in, hidden)") && !first.contains("hunter2"), "{first}");
    assert!(first.len() < 2500, "the reading is short ({} characters)", first.len());

    // Several steps in one call; after them only what changed comes back.
    let (q, c, news, search) = (number(&first, "Search products"), number(&first, "select \"Country\""), number(&first, "Send me news"), number(&first, "button \"Search\""));
    let began = std::time::Instant::now();
    let (ok, t) = run(&mut b, json!({ "steps": [
        { "do": "type", "ref": q, "text": "red shoes" },
        { "do": "select", "ref": c, "option": "norway" },
        { "do": "click", "ref": news },
        { "do": "click", "ref": search }
    ] })).await;
    println!("four steps took {:?}", began.elapsed());
    assert!(ok, "{t}");
    assert!(t.contains("Changed since you last read it"), "{t}");
    assert!(t.contains("= \"red shoes\"") && t.contains("= \"Norway\"") && t.contains("(checked)") && t.contains("message \"Searched for red shoes\""), "{t}");
    assert!(!t.contains("Bottom link"), "what did not change is not sent again:\n{t}");
    assert!(began.elapsed() < std::time::Duration::from_secs(8));

    // Enter submits; typing replaces what was there.
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "type", "ref": q, "text": "blue hat", "submit": true }] })).await;
    assert!(ok && t.contains("Searched for blue hat"), "{t}");

    // A plain div with a click handler, a button in a shadow root, and one in a frame, all by number.
    for (name, said) in [("Plain div card", "Card pressed"), ("Shadow button", "Shadow button pressed"), ("Inside frame", "Frame button pressed")] {
        let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "click", "ref": number(&first, name) }] })).await;
        assert!(ok && t.contains(said), "{name}: {t}");
    }

    // Something lies on top of the button: it is still pressed, and the model is told how.
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "click", "ref": number(&first, "Under cover") }] })).await;
    assert!(ok && t.contains("lies on top of it") && t.contains("Covered button pressed"), "{t}");

    // Content that arrives late is waited for, and shows up as a change.
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "click", "ref": number(&first, "Load more") }, { "do": "wait", "for": "Late item" }] })).await;
    assert!(ok && t.contains("+ [") && t.contains("button \"Late item\""), "{t}");
    let late = number(&t, "Late item");

    // What the page logs is kept for debugging.
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "click", "ref": late }, { "do": "console" }] })).await;
    assert!(ok && t.contains("late item failed: code 42"), "{t}");

    // A box put up by the page does not hang anything: it is answered and reported.
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "click", "ref": number(&first, "Check stock") }] })).await;
    assert!(ok && t.contains("an alert box saying \"Stock is low\""), "{t}");

    // A thing that is gone says so, with the page as it is now, instead of clicking something else.
    let gone = number(&first, "Remove me");
    let (ok, _) = run(&mut b, json!({ "steps": [{ "do": "click", "ref": gone }] })).await;
    assert!(ok);
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "click", "ref": gone }, { "do": "click", "ref": search }] })).await;
    assert!(!ok && t.contains("There is no [") && t.contains("on the page now") && t.contains("The step after it was not run"), "{t}");
    // A switched-off button is not pressed in vain.
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "click", "ref": number(&first, "Cannot press") }] })).await;
    assert!(!ok && t.contains("switched off"), "{t}");

    // The page's words, a search in them, one thing in detail, a file for a file field, a script.
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "text", "find": "send me" }] })).await;
    assert!(ok && t.contains("Send me news") && t.contains("1 line of the page's text contains"), "{t}");
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "text", "find": "no such words anywhere" }] })).await;
    assert!(ok && t.contains("does not contain"), "{t}");
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "info", "ref": number(&first, "About us") }] })).await;
    assert!(ok && t.contains("<a>") && t.contains("#about"), "{t}");
    let file = number(&first, "no file chosen");
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "upload", "ref": file, "path": upload.to_string_lossy() }, { "do": "read" }] })).await;
    assert!(ok && t.contains("1 file(s) chosen"), "{t}");
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "js", "code": "document.querySelectorAll('button').length" }] })).await;
    assert!(ok && t.contains("The script returned:") && t.lines().any(|l| l.trim().parse::<u32>().is_ok_and(|n| n >= 5)), "{t}");
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "js", "code": "const a = 2; return a * 21;" }] })).await;
    assert!(ok && t.contains("42"), "{t}");

    // Keys, scrolling, and a picture.
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "scroll", "to": "bottom" }, { "do": "press", "key": "Home" }, { "do": "screenshot" }] })).await;
    assert!(ok && t.contains("Took a picture of the page"), "{t}");
    let steps = parse_steps(&json!({ "do": "screenshot" })).unwrap();
    let (_, _, pictures) = b.run(&steps, &home).await;
    assert!(pictures.len() == 1 && pictures[0].0.is_file() && pictures[0].1.starts_with("data:image/jpeg;base64,"));

    // A link that opens a new tab: the new tab is LS Code's, and it is told about it.
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "click", "ref": number(&first, "Open help") }] })).await;
    assert!(ok && t.contains("The page opened a new tab: tab "), "{t}");
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "tabs" }] })).await;
    assert!(ok && t.matches("(yours)").count() >= 2 && t.contains("<- you are here"), "{t}");
    // The browser's first, empty tab stands in for a tab of the user's: listed, numbered, not touched.
    assert!(t.contains("(the user's)"), "{t}");
    let theirs: u32 = t.lines().find(|l| l.contains("(the user's)")).and_then(|l| l.trim().strip_prefix("tab ")?.split(' ').next()?.parse().ok()).unwrap();
    assert!(b.is_users(theirs) && b.foreign_tab(theirs).await.is_some());
    assert!(!b.is_users(b.current().unwrap()));

    // Going elsewhere gives a whole new page, not a list of changes; and back again.
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "open", "url": "about:blank" }, { "do": "back" }] })).await;
    assert!(ok && t.contains("Went back.") && t.contains("h1 \"Shop\"") && !t.contains("Changed since"), "{t}");

    // Things can be acted on by what they are called, in the same call that opens the page.
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "open", "url": "shop.html" }, { "do": "type", "name": "Search products", "text": "green socks" }, { "do": "select", "name": "Country", "option": "Canada" }, { "do": "click", "name": "search" }] })).await;
    assert!(ok && t.contains("message \"Searched for green socks\"") && t.contains("= \"Canada\""), "{t}");
    // A name nothing has, and a name several things share, are answered so the model can go on.
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "click", "name": "Buy everything" }] })).await;
    assert!(!ok && t.contains("Nothing on the page is called \"Buy everything\"") && t.contains("button \"Search\""), "{t}");
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "click", "name": "s" }] })).await;
    assert!(!ok && t.contains("More than one thing on the page is called \"s\"") && t.contains("] "), "{t}");

    // A file in the project is opened by its name alone.
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "open", "url": "shop.html" }] })).await;
    assert!(ok && t.contains("h1 \"Shop\""), "{t}");

    // Mistakes are answered in words the model can act on.
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "click" }] })).await;
    assert!(!ok && t.contains("needs ref"), "{t}");
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "open", "url": "javascript:alert(1)" }] })).await;
    assert!(!ok && t.contains("Only http, https and file"), "{t}");
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "select", "ref": c, "option": "Atlantis" }] })).await;
    assert!(!ok && t.contains("\"Pakistan\", \"Norway\", \"Canada\""), "{t}");

    // Words on a button that spend money or close an account are recognised; ordinary ones are not.
    for yes in ["Pay", "Pay $20.00", "Buy now", "Place your order", "Submit order", "Subscribe", "Delete my account", "Checkout (3 items)"] {
        assert!(crate::browser::commits(yes), "{yes}");
    }
    for no in ["Payment methods", "Search", "Save", "Next", "Delete draft", "Order history", "Buyer guide", "Sign in", "Transferred files"] {
        assert!(!crate::browser::commits(no), "{no}");
    }
    assert!(crate::browser::local_host("localhost") && crate::browser::local_host("127.0.0.1") && crate::browser::local_host("shop.test") && !crate::browser::local_host("example.com"));
    // A page on this computer is the user's own work: a password typed there is not held back.
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "open", "url": "shop.html" }, { "do": "type", "name": "Password", "text": "test-only" }] })).await;
    assert!(ok && b.pending.is_none(), "{t}");
    // The page can be looked at as on a phone, and put back.
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "device", "size": "phone" }, { "do": "js", "code": "innerWidth" }] })).await;
    assert!(ok && t.contains("as on a phone") && t.contains("390"), "{t}");
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "device", "size": "desktop" }] })).await;
    assert!(ok && t.contains("normal size"), "{t}");

    // While it works, its own tabs stay few: beyond the limit the oldest is closed and the model is told,
    // and it is reminded of the ones still open.
    let opens: Vec<Value> = (0..crate::browser::MAX_OWN_TABS + 2).map(|_| json!({ "do": "open", "url": "shop.html", "new_tab": true })).collect();
    let (ok, t) = run(&mut b, json!({ "steps": opens })).await;
    assert!(ok && t.contains("LS Code closed tab") && t.contains("still have tab"), "{t}");
    let (_, t) = run(&mut b, json!({ "steps": [{ "do": "tabs" }] })).await;
    let mine = t.lines().filter(|l| l.trim_start().starts_with("tab ") && l.contains("(yours)")).count();
    assert_eq!(mine, crate::browser::MAX_OWN_TABS, "{t}");
    assert!(t.contains("<- you are here"), "the tab it is in is never the one closed: {t}");

    // When a task is over, the tabs LS Code opened are closed. A tab opened to be kept stays, and
    // so does every tab that was the user's (here: the one the browser started with).
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "open", "url": "shop.html", "new_tab": true }, { "do": "open", "url": "shop.html", "new_tab": true, "keep": true }, { "do": "tabs" }] })).await;
    assert!(ok, "{t}");
    // Counted afresh: the tidying after those steps may have closed one.
    let (_, t) = run(&mut b, json!({ "steps": [{ "do": "tabs" }] })).await;
    let count = |text: &str, whose: &str| text.lines().filter(|l| l.trim_start().starts_with("tab ") && l.contains(&format!("({whose})"))).count();
    let (mine_before, theirs_before) = (count(&t, "yours"), count(&t, "the user's"));
    assert!(mine_before >= 2 && theirs_before >= 1, "{t}");
    // A tab of the user's is not LS Code's to close, even when asked to.
    let theirs: u64 = t.lines().find(|l| l.contains("(the user's)")).and_then(|l| l.trim_start().strip_prefix("tab ")).and_then(|l| l.split(' ').next()).and_then(|n| n.parse().ok()).expect("the user's tab has a number");
    let (ok, said) = run(&mut b, json!({ "steps": [{ "do": "close", "tab": theirs }] })).await;
    assert!(!ok && said.contains("is the user's own tab"), "{said}");
    let closed = b.close_mine().await;
    assert_eq!(closed, mine_before - 1, "all of LS Code's tabs but the kept one");
    let (_, t) = run(&mut b, json!({ "steps": [{ "do": "tabs" }] })).await;
    assert_eq!((count(&t, "yours"), count(&t, "the user's")), (1, 1), "{t}");
    assert!(b.alive());
    drop(b);
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    let _ = std::fs::remove_dir_all(&home);
}

/// A page laid out by hand, so every thing has a known place: buttons near and far, one at the
/// right edge, fields, two plain white boxes of the same size, a box the page opens over
/// everything, and a link to a second page.
const POINTER_PAGE: &str = r##"<!doctype html><html><head><title>Pointer test</title><style>
body{margin:0;font-family:sans-serif;background:#fff}
button,input,select,a{position:absolute}
#a{left:40px;top:40px;width:120px;height:40px}
#hov{left:300px;top:40px;width:120px;height:40px}
#dlgopen{left:460px;top:40px;width:120px;height:40px}
#edge{right:4px;top:120px;width:90px;height:36px}
#q{left:40px;top:200px;width:200px;height:30px}
#c{left:40px;top:260px;width:200px;height:30px}
.white{position:absolute;width:120px;height:90px;background:#fff}
#w1{left:40px;top:330px}#w2{left:240px;top:330px}
#next{left:40px;top:450px}
#far{left:300px;top:2600px;width:140px;height:40px}
#out{position:fixed;left:8px;bottom:4px;margin:0}
dialog button{position:static}
</style></head><body>
<button id="a">Alpha</button><button id="hov">Hover me</button><button id="dlgopen">Open box</button>
<button id="edge">Edge</button>
<input id="q" aria-label="Query"><select id="c" aria-label="Colour"><option>Red</option><option>Green</option></select>
<div class="white" id="w1" tabindex="0" aria-label="White one"></div><div class="white" id="w2" tabindex="0" aria-label="White two"></div>
<a id="next" href="second.html">Next page</a>
<button id="far">Far away</button>
<dialog id="dlg"><p>In the box</p><button id="inbox">Inside box</button></dialog>
<p id="out" role="status"></p>
<div style="height:3200px"></div>
<script>
const out=document.getElementById('out');window.clicks=[];
document.addEventListener('click',e=>{window.clicks.push([e.clientX,e.clientY,e.target.id]);out.textContent='Clicked '+e.target.id},true);
document.getElementById('hov').addEventListener('mouseover',()=>{out.textContent='Hovered'});
document.getElementById('dlgopen').addEventListener('click',()=>document.getElementById('dlg').showModal());
document.getElementById('inbox').addEventListener('click',()=>document.getElementById('dlg').close());
</script></body></html>"##;

const SECOND_PAGE: &str = r##"<!doctype html><html><head><title>Second page</title></head><body style="margin:0">
<button id="s" style="position:absolute;left:500px;top:300px;width:140px;height:40px" onclick="document.getElementById('out').textContent='Second pressed'">Second button</button>
<p id="out" role="status" style="position:fixed;left:8px;bottom:4px;margin:0"></p></body></html>"##;

/// A page that allows no style sheets and no HTML made from text: what a bank or a mail site sends.
const STRICT_PAGE: &str = r##"<!doctype html><html><head><title>Strict page</title>
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline'; style-src 'none'; require-trusted-types-for 'script'">
</head><body>
<button id="s" onclick="document.getElementById('out').textContent='Strict pressed'">Strict button</button>
<p id="out" role="status"></p></body></html>"##;

/// A scratch home with its own browser profile, and the address of a file in it.
fn scratch(name: &str) -> std::path::PathBuf {
    let home = std::env::temp_dir().join(format!("lscode-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(home.clone()));
    // The test must not be seen: no window.
    unsafe { std::env::set_var("LSCODE_BROWSER_HEADLESS", "1") };
    home
}

/// The middle of a thing on the page, as the browser sees it.
async fn middle(b: &Browser, id: &str) -> (i64, i64) {
    let r = b.ask(&format!("(()=>{{const r=document.getElementById({id:?}).getBoundingClientRect();return [Math.round(r.left+r.width/2),Math.round(r.top+r.height/2)]}})()")).await;
    (r[0].as_i64().unwrap_or(-1), r[1].as_i64().unwrap_or(-1))
}

fn near(a: i64, b: i64) -> bool {
    (a - b).abs() <= 1
}

/// What a picture shows, read by the browser itself: its width, its height, and how many of its
/// dots are not white.
async fn drawn(b: &Browser, data: &str) -> (i64, i64, i64) {
    let r = b.ask(&format!("(async()=>{{const i=new Image();i.src={};await i.decode();const c=document.createElement('canvas');c.width=i.width;c.height=i.height;const x=c.getContext('2d');x.drawImage(i,0,0);const d=x.getImageData(0,0,c.width,c.height).data;let n=0;for(let k=0;k<d.length;k+=4)if(d[k]<235||d[k+1]<235||d[k+2]<235)n++;return [i.width,i.height,n]}})()", json!(data))).await;
    (r[0].as_i64().unwrap_or(-1), r[1].as_i64().unwrap_or(-1), r[2].as_i64().unwrap_or(-1))
}

/// The picture the AI gets of one thing on the page, as its data.
async fn picture(b: &mut Browser, home: &std::path::Path, n: u64) -> String {
    let steps = parse_steps(&json!({ "do": "screenshot", "ref": n })).unwrap();
    let (ok, text, pictures) = b.run(&steps, home).await;
    assert!(ok && pictures.len() == 1, "{text}");
    pictures[0].1.clone()
}

/// What a picture shows, read by the browser itself: its width, its height, and how many in a
/// hundred of its dots are of the colour `rgb` (near enough for a JPEG).
async fn share(b: &Browser, data: &str, rgb: [i64; 3]) -> (i64, i64, i64) {
    let r = b.ask(&format!("(async()=>{{const i=new Image();i.src={};await i.decode();const c=document.createElement('canvas');c.width=i.width;c.height=i.height;const x=c.getContext('2d');x.drawImage(i,0,0);const d=x.getImageData(0,0,c.width,c.height).data,w={};let n=0;for(let k=0;k<d.length;k+=4)if(Math.abs(d[k]-w[0])<48&&Math.abs(d[k+1]-w[1])<48&&Math.abs(d[k+2]-w[2])<48)n++;return [i.width,i.height,Math.round(100*n/(d.length/4))]}})()", json!(data), json!(rgb))).await;
    (r[0].as_i64().unwrap_or(-1), r[1].as_i64().unwrap_or(-1), r[2].as_i64().unwrap_or(-1))
}

/// The pointer's tip is at the middle of a thing.
async fn tip_is_on(b: &Browser, id: &str) -> bool {
    let (s, (x, y)) = (b.pointer_state().await, middle(b, id).await);
    s["on"] == true && near(s["tip"][0].as_i64().unwrap_or(-9), x) && near(s["tip"][1].as_i64().unwrap_or(-9), y)
}

#[tokio::test]
async fn the_pointer_shows_the_work_and_changes_none_of_it() {
    if crate::design_render::find_browser().is_none() {
        eprintln!("skipped: no browser on this computer");
        return;
    }
    let home = scratch("pointer-test");
    for (name, text) in [("page.html", POINTER_PAGE), ("second.html", SECOND_PAGE), ("strict.html", STRICT_PAGE)] {
        std::fs::write(home.join(name), text).unwrap();
    }
    let (endpoint, child) = start_own().await.expect("the browser starts");
    let mut b = Browser::connect(&endpoint, true, child).await.expect("it connects");

    // Unless it is asked for, there is no pointer and no trace of one in the page.
    assert!(!b.looks.pointer);
    let (ok, first) = run(&mut b, json!({ "steps": [{ "do": "open", "url": "page.html" }, { "do": "click", "name": "Alpha" }] })).await;
    assert!(ok && first.contains("message \"Clicked a\""), "{first}");
    assert_eq!(b.ask("typeof window.__lsp").await, json!("undefined"));
    assert_eq!(b.ask("document.querySelectorAll('ls-pointer').length").await, json!(0));

    // Asked for: it is drawn in a tab that is showing. Here no tab is, so it is told to draw anyway.
    b.looks.pointer = true;
    b.looks.always = true;
    let began = std::time::Instant::now();
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "click", "name": "Alpha" }] })).await;
    assert!(ok && t.contains("Clicked ["), "{t}");
    assert!(began.elapsed() < std::time::Duration::from_secs(4), "a click with the pointer took {:?}", began.elapsed());
    let s = b.pointer_state().await;
    println!("pointer: {s}");
    assert!(s["on"] == true && s["seen"] == true, "{s}");
    assert_eq!((s["name"].as_str(), s["colour"].as_str()), (Some("LS Code"), Some("#f0a63a")));
    // Its tip is where the click landed: the middle of the button, which is where the page saw the click.
    assert!(tip_is_on(&b, "a").await, "{s}");
    let (x, y) = middle(&b, "a").await;
    let last = b.ask("window.clicks[window.clicks.length-1]").await;
    assert!(near(last[0].as_i64().unwrap(), x) && near(last[1].as_i64().unwrap(), y) && last[2] == "a", "{last}");
    assert_eq!(s["presses"], json!(1), "one click, one mark");
    assert_eq!(b.ask("window.clicks.length").await, json!(2), "one click each time, never two");
    // It sits above the page, in the top layer, and clicks go through it to what is under it.
    assert!(s["top"] == true, "{s}");
    assert_eq!(b.ask(&format!("document.elementFromPoint({x},{y}).id")).await, json!("a"));
    assert_eq!(b.ask("document.querySelectorAll('ls-pointer').length").await, json!(1));
    // The AI does not read it: not as a thing on the page, and not as words.
    let (_, page) = run(&mut b, json!({ "steps": [{ "do": "read", "all": true }] })).await;
    assert!(!page.to_lowercase().contains("ls-pointer") && !page.contains("LS Code"), "{page}");
    let (_, words) = run(&mut b, json!({ "steps": [{ "do": "text" }] })).await;
    assert!(!words.contains("LS Code"), "{words}");
    // Nothing changed for the AI: after a click only what changed comes back, as before.
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "click", "name": "Alpha" }] })).await;
    assert!(ok && t.contains("Nothing the page shows has changed"), "{t}");

    // Moving the mouse over something takes the pointer there without a click mark.
    let before = b.pointer_state().await["presses"].as_u64().unwrap();
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "hover", "name": "Hover me" }] })).await;
    assert!(ok && t.contains("message \"Hovered\""), "{t}");
    assert!(tip_is_on(&b, "hov").await);
    assert_eq!(b.pointer_state().await["presses"].as_u64().unwrap(), before);

    // Typing and choosing: the pointer goes to the field, and the field gets what it should.
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "type", "name": "Query", "text": "blue hat" }] })).await;
    assert!(ok && t.contains("= \"blue hat\""), "{t}");
    assert!(tip_is_on(&b, "q").await);
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "select", "name": "Colour", "option": "green" }] })).await;
    assert!(ok && t.contains("= \"Green\""), "{t}");
    assert!(tip_is_on(&b, "c").await);

    // A thing far down the page is brought into view smoothly, and ends where a jump would have
    // put it: asking for the jump afterwards moves nothing.
    let glides = b.pointer_state().await["glides"].as_u64().unwrap();
    let began = std::time::Instant::now();
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "click", "name": "Far away" }] })).await;
    println!("a click far down the page took {:?}", began.elapsed());
    assert!(ok && t.contains("message \"Clicked far\""), "{t}");
    assert!(began.elapsed() < std::time::Duration::from_secs(6));
    let at = b.ask("Math.round(scrollY)").await.as_i64().unwrap();
    assert!(at > 1500, "the page went down to it: {at}");
    b.ask("document.getElementById('far').scrollIntoView({block:'center',inline:'center',behavior:'instant'})").await;
    assert!(near(b.ask("Math.round(scrollY)").await.as_i64().unwrap(), at), "it ended where the jump ends");
    assert!(tip_is_on(&b, "far").await);
    assert!(b.pointer_state().await["glides"].as_u64().unwrap() > glides, "it travelled there");
    let last = b.ask("window.clicks[window.clicks.length-1]").await;
    assert_eq!(last[2], json!("far"));

    // Scrolling moves smoothly and ends exactly where the jump would: the top, most of a screen
    // down, back up, and the very bottom.
    let (ok, _) = run(&mut b, json!({ "steps": [{ "do": "scroll", "to": "top" }] })).await;
    assert!(ok);
    assert_eq!(b.ask("Math.round(scrollY)").await, json!(0));
    let screen = b.ask("innerHeight").await.as_f64().unwrap();
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "scroll", "to": "down" }] })).await;
    assert!(ok && t.contains("Scrolled down."), "{t}");
    assert!(near(b.ask("Math.round(scrollY)").await.as_i64().unwrap(), (screen * 0.85).round() as i64), "most of a screen down");
    let (ok, _) = run(&mut b, json!({ "steps": [{ "do": "scroll", "to": "down" }, { "do": "scroll", "to": "up" }, { "do": "scroll", "to": "up" }] })).await;
    assert!(ok);
    assert_eq!(b.ask("Math.round(scrollY)").await, json!(0), "down twice and up twice is back at the top");
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "scroll", "to": "bottom" }] })).await;
    assert!(ok && t.contains("Scrolled to the bottom."), "{t}");
    assert_eq!(b.ask("Math.round(scrollY)>=document.documentElement.scrollHeight-innerHeight-1").await, json!(true));
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "scroll", "name": "Alpha" }] })).await;
    assert!(ok && t.contains("Scrolled to ["), "{t}");
    assert_eq!(b.ask("Math.round(scrollY)").await, json!(0), "the first button is in view again");

    // Near the right edge the name goes to the other side, so it is never cut off.
    let (ok, _) = run(&mut b, json!({ "steps": [{ "do": "click", "name": "Edge" }] })).await;
    assert!(ok && tip_is_on(&b, "edge").await);
    let s = b.pointer_state().await;
    assert!(s["tag"][1].as_i64().unwrap() <= b.ask("innerWidth").await.as_i64().unwrap(), "the name stays on the page: {s}");

    // A box the page opens over everything: the pointer is above it too, and the button in it is pressed.
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "click", "name": "Open box" }] })).await;
    assert!(ok && t.contains("dialog"), "{t}");
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "click", "name": "Inside box" }] })).await;
    assert!(ok && t.contains("message \"Clicked inbox\""), "{t}");
    assert!(b.pointer_state().await["top"] == true);
    assert_eq!(b.ask("document.getElementById('dlg').open").await, json!(false));

    // A picture the AI takes shows the page, not the pointer. The pointer is put over one of two
    // white boxes of the same size: the two pictures are then the same, byte for byte.
    let (_, page) = run(&mut b, json!({ "steps": [{ "do": "hover", "name": "White one" }, { "do": "read" }] })).await;
    assert!(tip_is_on(&b, "w1").await);
    let (one, two) = (number(&page, "White one"), number(&page, "White two"));
    let under = picture(&mut b, &home, one).await;
    let beside = picture(&mut b, &home, two).await;
    let (under, beside) = (drawn(&b, &under).await, drawn(&b, &beside).await);
    println!("pictures of the two white boxes (width, height, dots that are not white): {under:?} and {beside:?}");
    assert_eq!(under, (120, 90, 0), "the box under the pointer is in the picture as the page has it: all white");
    assert_eq!(beside, (120, 90, 0));
    assert!(b.pointer_state().await["seen"] == true, "and the pointer is back afterwards");
    // Left in, the pointer does show in such a picture, so the check above would have caught it.
    b.looks.pointer = false;
    let left_in = picture(&mut b, &home, one).await;
    let left_in = drawn(&b, &left_in).await;
    println!("with the pointer left in: {left_in:?}");
    assert!(left_in.0 == 120 && left_in.1 == 90 && left_in.2 > 150, "{left_in:?}");
    b.looks.pointer = true;

    // A robot's pointer has the robot's name and colour.
    b.looks.name = "Scout".to_string();
    b.looks.colour = crate::browser::COLOURS[2].to_string();
    let (ok, _) = run(&mut b, json!({ "steps": [{ "do": "click", "name": "Alpha" }] })).await;
    assert!(ok);
    let s = b.pointer_state().await;
    assert_eq!((s["name"].as_str(), s["colour"].as_str()), (Some("Scout"), Some("#4a8df0")));
    assert_eq!(b.ask("document.querySelectorAll('ls-pointer').length").await, json!(1), "one pointer, not two");
    // A name is only ever shown as text, cut to a sane length; a colour that is not one is not used.
    b.looks.name = "<img src=x onerror=window.bad=1> a very long name indeed, far too long".to_string();
    b.looks.colour = "red;background:url(x)".to_string();
    let (ok, _) = run(&mut b, json!({ "steps": [{ "do": "click", "name": "Alpha" }] })).await;
    assert!(ok);
    let s = b.pointer_state().await;
    assert!(s["name"].as_str().unwrap().chars().count() <= 24 && s["colour"] == "#f0a63a", "{s}");
    assert_eq!(b.ask("typeof window.bad").await, json!("undefined"));
    b.looks.name = "LS Code".to_string();
    b.looks.colour = crate::browser::COLOURS[0].to_string();

    // On the next page the pointer carries on from where it was.
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "click", "name": "Next page" }] })).await;
    assert!(ok && t.contains("Second page"), "{t}");
    assert_eq!(b.pointer_state().await, Value::Null, "a new page has none until the AI acts on it");
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "click", "name": "Second button" }] })).await;
    assert!(ok && t.contains("message \"Second pressed\""), "{t}");
    let s = b.pointer_state().await;
    assert!(tip_is_on(&b, "s").await && s["glides"] == json!(1), "it travelled from where it was to the button: {s}");

    // A page that forbids style sheets and HTML made from text still shows it, and is still worked.
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "open", "url": "strict.html" }, { "do": "click", "name": "Strict button" }] })).await;
    assert!(ok && t.contains("message \"Strict pressed\""), "{t}");
    assert!(tip_is_on(&b, "s").await, "{}", b.pointer_state().await);

    // A tab handed to the user has no pointer of the AI's left on it. Nor has any page once the task is over.
    let (ok, _) = run(&mut b, json!({ "steps": [{ "do": "show" }] })).await;
    assert!(ok);
    assert!(b.pointer_state().await["on"] == false);
    let (ok, _) = run(&mut b, json!({ "steps": [{ "do": "click", "name": "Strict button" }] })).await;
    assert!(ok && b.pointer_state().await["on"] == true);
    b.put_pointer_away().await;
    assert!(b.pointer_state().await["on"] == false);
    assert_eq!(b.ask("document.querySelectorAll('ls-pointer').length").await, json!(0));

    // Switched off again, it is gone for good: nothing is drawn, and steps run as they always did.
    b.looks.pointer = false;
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "open", "url": "page.html" }, { "do": "click", "name": "Far away" }, { "do": "scroll", "to": "top" }] })).await;
    assert!(ok && t.contains("Clicked ["), "{t}");
    assert_eq!(b.ask("typeof window.__lsp").await, json!("undefined"));

    drop(b);
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    let _ = std::fs::remove_dir_all(&home);
}

/// A long and wide page with a coloured thing in each place a picture of one thing can miss: at
/// the top, far below the first screen, far to the right, in a frame further down, one taller
/// than the window, and a bar fixed to the window. It counts the times it is told the window
/// was resized.
const PICTURE_PAGE: &str = r##"<!doctype html><html><head><title>Picture test</title><style>
body{margin:0;background:#fff;width:4200px;height:6000px}
.box{position:absolute;width:160px;height:80px}
#blue{left:40px;top:40px;background:#00f}
#red{left:300px;top:2600px;background:#f00}
#orange{left:3700px;top:200px;background:#ffa000}
#green{position:absolute;left:40px;top:3200px;width:120px;height:1800px;background:#00a000}
#bar{position:fixed;right:0;top:0;width:200px;height:50px;background:#f0f}
#fr{position:absolute;left:600px;top:1800px;width:300px;height:200px;border:6px solid #fff;padding:0}
</style></head><body>
<div class="box" id="blue" tabindex="0" aria-label="Blue box"></div>
<div class="box" id="red" tabindex="0" aria-label="Red box"></div>
<div class="box" id="orange" tabindex="0" aria-label="Orange box"></div>
<div id="green" tabindex="0" aria-label="Tall green box"></div>
<div id="bar" tabindex="0" aria-label="Corner bar"></div>
<iframe id="fr" srcdoc="<body style='margin:0;background:#fff'><div tabindex='0' aria-label='Framed box' style='position:absolute;left:60px;top:60px;width:120px;height:80px;background:#0ff'></div></body>"></iframe>
<script>window.resizes=0;addEventListener('resize',()=>window.resizes++)</script>
</body></html>"##;

#[tokio::test]
async fn a_picture_of_one_thing_shows_that_thing_wherever_it_is_on_the_page() {
    if crate::design_render::find_browser().is_none() {
        eprintln!("skipped: no browser on this computer");
        return;
    }
    // Not "picture-test": app::tests has a folder of that name, and the two run side by side.
    let home = scratch("element-picture-test");
    std::fs::write(home.join("picture.html"), PICTURE_PAGE).unwrap();
    let (endpoint, child) = start_own().await.expect("the browser starts");
    let mut b = Browser::connect(&endpoint, true, child).await.expect("it connects");
    let (ok, page) = run(&mut b, json!({ "steps": [{ "do": "open", "url": "picture.html" }, { "do": "read", "all": true }] })).await;
    assert!(ok, "{page}");
    // Where the page is scrolled to, and how often it was told its window was resized.
    async fn at(b: &Browser) -> (i64, i64, i64) {
        let s = b.ask("[Math.round(scrollX),Math.round(scrollY),window.resizes]").await;
        (s[0].as_i64().unwrap_or(-1), s[1].as_i64().unwrap_or(-1), s[2].as_i64().unwrap_or(-1))
    }

    // At the top of the page, as before.
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "screenshot", "ref": number(&page, "Blue box") }] })).await;
    assert!(ok && t.contains("Took a picture of that part of the page"), "{t}");
    let blue = picture(&mut b, &home, number(&page, "Blue box")).await;
    let blue = share(&b, &blue, [0, 0, 255]).await;
    println!("blue box at the top: {blue:?}");
    assert!(blue.0 == 160 && blue.1 == 80 && blue.2 >= 90, "{blue:?}");

    // Far below the first screen: the page is scrolled to it, and the picture is of it, not of
    // whatever lies a scroll's worth above it (nor a blank strip).
    let red = picture(&mut b, &home, number(&page, "Red box")).await;
    let (x, y, resized) = at(&b).await;
    let red = share(&b, &red, [255, 0, 0]).await;
    println!("red box 2600px down, page scrolled to {x},{y}: {red:?}");
    assert!(y > 1500, "the page went down to it: {y}");
    assert!(red.0 == 160 && red.1 == 80 && red.2 >= 90, "{red:?}");

    // Far to the right.
    let orange = picture(&mut b, &home, number(&page, "Orange box")).await;
    let (x, _, _) = at(&b).await;
    let orange = share(&b, &orange, [255, 160, 0]).await;
    println!("orange box 3700px across, page scrolled to x {x}: {orange:?}");
    assert!(x > 2000, "the page went across to it: {x}");
    assert!(orange.0 == 160 && orange.1 == 80 && orange.2 >= 90, "{orange:?}");

    // In a frame of the same site further down, past the frame's border.
    let framed = picture(&mut b, &home, number(&page, "Framed box")).await;
    let framed = share(&b, &framed, [0, 255, 255]).await;
    println!("box in a frame: {framed:?}");
    assert!(framed.0 == 120 && framed.1 == 80 && framed.2 >= 90, "{framed:?}");

    // A bar fixed to the window, with the page scrolled far down.
    b.ask("scrollTo(0,2000)").await;
    let bar = picture(&mut b, &home, number(&page, "Corner bar")).await;
    let bar = share(&b, &bar, [255, 0, 255]).await;
    println!("bar fixed to the window, page scrolled down: {bar:?}");
    assert!(bar.0 == 200 && bar.1 == 50 && bar.2 >= 90, "{bar:?}");

    // None of those needed the page drawn beyond its window, so the page was never told its
    // window was resized (which some pages answer by closing an open menu).
    assert_eq!(at(&b).await.2, resized, "pictures of things on the screen do not resize the page's window");
    assert_eq!(resized, 0);

    // Taller than the window: all of it, drawn beyond the window.
    let green = picture(&mut b, &home, number(&page, "Tall green box")).await;
    let green = share(&b, &green, [0, 160, 0]).await;
    println!("box 1800px tall: {green:?}");
    assert!(green.0 == 120 && green.1 == 1800 && green.2 >= 95, "{green:?}");

    // On a phone (two dots to a pixel, the page zoomed out to fit): still that thing, scrolled to.
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "device", "size": "phone" }] })).await;
    assert!(ok, "{t}");
    let red = picture(&mut b, &home, number(&page, "Red box")).await;
    let (_, y, _) = at(&b).await;
    let red = share(&b, &red, [255, 0, 0]).await;
    println!("red box on a phone, page scrolled to y {y}: {red:?}");
    assert!(y > 0, "the page went down to it: {y}");
    assert!(red.0 == 160 * 2 && red.1 == 80 * 2 && red.2 >= 90, "{red:?}");
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "device", "size": "desktop" }] })).await;
    assert!(ok, "{t}");

    // A thing that is gone says so, and no picture is taken.
    let red_ref = number(&page, "Red box");
    b.ask("document.getElementById('red').remove()").await;
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "screenshot", "ref": red_ref }] })).await;
    assert!(!ok && t.contains("There is no ["), "{t}");

    drop(b);
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    let _ = std::fs::remove_dir_all(&home);
}

#[tokio::test]
async fn each_ai_can_have_a_browser_window_of_its_own() {
    if crate::design_render::find_browser().is_none() {
        eprintln!("skipped: no browser on this computer");
        return;
    }
    let home = scratch("windows-test");
    std::fs::write(home.join("page.html"), POINTER_PAGE).unwrap();
    std::fs::write(home.join("second.html"), SECOND_PAGE).unwrap();
    let (endpoint, child) = start_own().await.expect("the browser starts");
    let mut b = Browser::connect(&endpoint, true, child).await.expect("it connects");
    assert_eq!(b.window_count().await, 1, "the browser starts with one window");

    // Without the setting, a tab is opened in the window that is there.
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "open", "url": "page.html" }] })).await;
    assert!(ok, "{t}");
    assert_eq!((b.window_count().await, b.own_window()), (1, None));
    let shared = b.window_now().await.unwrap().0;
    assert_eq!(b.close_mine().await, 1);

    // With it, the AI's first tab opens a window of its own, at the usual place.
    b.looks.window = true;
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "open", "url": "page.html" }] })).await;
    assert!(ok && t.contains("Pointer test"), "{t}");
    let (mine, place) = b.window_now().await.unwrap();
    assert!(mine != shared && b.own_window() == Some(mine) && b.window_count().await == 2);
    assert_eq!(place, Some([80, 60, 1180, 820]));

    // Going to another address stays in that tab and that window.
    let (ok, _) = run(&mut b, json!({ "steps": [{ "do": "open", "url": "second.html" }] })).await;
    assert!(ok && b.window_now().await.unwrap().0 == mine && b.window_count().await == 2);

    // A second tab of the AI's opens beside the first, in its window: no third window. It is the
    // AI's own tab like any other, not "a tab the page opened", and the two pages know nothing of each other.
    let first_tab = b.current().unwrap();
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "open", "url": "page.html", "new_tab": true }] })).await;
    assert!(ok && t.contains("Pointer test") && !t.contains("The page opened a new tab"), "{t}");
    assert!(b.current().unwrap() != first_tab);
    assert_eq!((b.window_now().await.unwrap().0, b.window_count().await), (mine, 2));
    assert_eq!(b.ask("String(window.opener)").await, json!("null"));
    let (_, tabs) = run(&mut b, json!({ "steps": [{ "do": "tabs" }] })).await;
    assert_eq!(tabs.matches("(yours)").count(), 2, "{tabs}");
    // Work in it goes on as in any tab.
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "click", "name": "Alpha" }] })).await;
    assert!(ok && t.contains("message \"Clicked a\""), "{t}");
    // A link the page itself opens in a new tab is still told to the AI as before.
    b.ask("(()=>{const a=document.getElementById('next');a.target='_blank'})()").await;
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "click", "name": "Next page" }] })).await;
    assert!(ok && t.contains("The page opened a new tab: tab "), "{t}");

    // The user moves the window. When the task is over its tabs are closed, and the window with
    // them; the next one opens where the user had put it.
    b.move_own_window([300, 140, 900, 640]).await;
    assert_eq!(b.window_now().await.unwrap().1, Some([300, 140, 900, 640]));
    assert!(b.close_mine().await >= 2);
    assert_eq!(b.window_count().await, 1, "the AI's window is gone with its tabs");
    let (ok, _) = run(&mut b, json!({ "steps": [{ "do": "open", "url": "page.html" }] })).await;
    assert!(ok);
    let (again, place) = b.window_now().await.unwrap();
    assert!(again != shared && b.window_count().await == 2);
    assert_eq!(place, Some([300, 140, 900, 640]), "where the user left the last one");
    assert_eq!(b.close_mine().await, 1);

    // Two robots of a crew of four. Each gets a window in its own cell of the screen.
    let robot = |i: usize| crate::browser::Looks { window: true, seat: Some(format!("testcrew/r{i}")), place: Some((i, 4)), name: format!("Robot {i}"), colour: crate::browser::COLOURS[i].to_string(), ..Default::default() };
    let mut one = Browser::connect(&endpoint, true, None).await.expect("a robot connects for itself");
    one.looks = robot(0);
    one.come_home().await;
    assert_eq!(one.current(), None, "a robot's first turn has no window yet");
    let mut two = Browser::connect(&endpoint, true, None).await.expect("so does the next");
    two.looks = robot(1);
    two.come_home().await;
    let (ok, _) = run(&mut one, json!({ "steps": [{ "do": "open", "url": "page.html" }] })).await;
    assert!(ok);
    let (ok, _) = run(&mut two, json!({ "steps": [{ "do": "open", "url": "second.html" }, { "do": "open", "url": "page.html", "new_tab": true }] })).await;
    assert!(ok);
    let ((w1, p1), (w2, p2)) = (one.window_now().await.unwrap(), two.window_now().await.unwrap());
    println!("robot windows: {p1:?} and {p2:?}");
    assert!(w1 != w2 && w1 != shared && w2 != shared, "a window each");
    assert_eq!(b.window_count().await, 3);
    let (p1, p2) = (p1.unwrap(), p2.unwrap());
    assert!(p1[0] != p2[0] || p1[1] != p2[1], "side by side, not on top of each other: {p1:?} {p2:?}");
    // Each robot's tabs are its own: neither sees the other's as its tab.
    let (_, tabs) = run(&mut one, json!({ "steps": [{ "do": "tabs" }] })).await;
    assert_eq!(tabs.matches("(yours)").count(), 1, "{tabs}");

    // A turn ends. The robot's window stays, with one tab; its other tabs are closed.
    assert_eq!(two.rest().await, 1, "the second robot had two tabs and keeps the one it was in");
    assert_eq!(one.rest().await, 0);
    assert_eq!(b.window_count().await, 3, "both windows stay between turns");
    drop(one);
    drop(two);
    // The next turn is a new session. It finds its window again and works on in it: no new window.
    let mut two = Browser::connect(&endpoint, true, None).await.expect("the robot's next turn connects");
    two.looks = robot(1);
    two.come_home().await;
    assert!(two.current().is_some() && two.own_window() == Some(w2), "it is back in its window");
    let (ok, t) = run(&mut two, json!({ "steps": [{ "do": "open", "url": "second.html" }, { "do": "click", "name": "Second button" }] })).await;
    assert!(ok && t.contains("message \"Second pressed\""), "{t}");
    assert_eq!((two.window_now().await.unwrap().0, b.window_count().await), (w2, 3));
    assert_eq!(two.window_now().await.unwrap().1, Some(p2), "where it was");
    // The user closes a robot's window. Its next turn opens a new one instead of failing.
    let mut one = Browser::connect(&endpoint, true, None).await.unwrap();
    one.looks = robot(0);
    one.come_home().await;
    assert_eq!(one.own_window(), Some(w1));
    let (ok, _) = run(&mut one, json!({ "steps": [{ "do": "close" }] })).await;
    assert!(ok);
    assert_eq!(one.rest().await, 0);
    drop(one);
    assert_eq!(b.window_count().await, 2);
    let mut one = Browser::connect(&endpoint, true, None).await.unwrap();
    one.looks = robot(0);
    one.come_home().await;
    assert_eq!(one.current(), None, "its window is gone, so it starts afresh");
    let (ok, _) = run(&mut one, json!({ "steps": [{ "do": "open", "url": "page.html" }] })).await;
    assert!(ok && b.window_count().await == 3);

    // With no window of its own (the setting off), a robot's turn leaves no tabs behind at all.
    let mut plain = Browser::connect(&endpoint, true, None).await.unwrap();
    plain.looks = crate::browser::Looks { seat: Some("testcrew/r3".to_string()), ..Default::default() };
    let (ok, _) = run(&mut plain, json!({ "steps": [{ "do": "open", "url": "page.html" }, { "do": "open", "url": "second.html", "new_tab": true }] })).await;
    assert!(ok);
    let before = b.window_count().await;
    assert_eq!(plain.rest().await, 2);
    plain.come_home().await;
    assert_eq!((plain.current(), b.window_count().await), (None, before));

    drop((one, two, plain));
    drop(b);
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    let _ = std::fs::remove_dir_all(&home);
}

// attach() preloads the controller in each document. An idle controller
// must never create the overlay or simulate motion in a background tab.
async fn assert_no_background_pointer(b: &Browser) {
    let state = b.pointer_state().await;
    if !state.is_null() {
        assert_eq!(state["on"], false, "{state}");
        assert_eq!(state["glides"], 0, "{state}");
        assert_eq!(state["presses"], 0, "{state}");
        assert!(state["tip"].is_null() && state["name"].is_null(), "{state}");
    }
    // Fail even if pointer_state() returned null because the page failed to reply.
    assert_eq!(b.ask("!window.__lsp || (!window.__lsp.host && !window.__lsp.has)").await, Value::Bool(true));
}

/// The one test that needs a browser window on the screen, so it is not run with the others:
/// `cargo test --bin lscode a_tab_gets_its_pointer_only_while_it_is_showing -- --ignored --nocapture`.
/// It checks that LS Code can tell which tab a person can be looking at, which nothing can be asked
/// about in a browser without a window.
#[tokio::test]
#[ignore]
async fn a_tab_gets_its_pointer_only_while_it_is_showing() {
    if crate::design_render::find_browser().is_none() {
        eprintln!("skipped: no browser on this computer");
        return;
    }
    let home = std::env::temp_dir().join(format!("lscode-showing-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(home.clone()));
    // A real window this time.
    unsafe { std::env::remove_var("LSCODE_BROWSER_HEADLESS") };
    std::fs::write(home.join("page.html"), POINTER_PAGE).unwrap();
    std::fs::write(home.join("second.html"), SECOND_PAGE).unwrap();
    // A page that never stops changing: it draws frames all the time, in front or not.
    std::fs::write(home.join("busy.html"), r##"<!doctype html><html><head><title>Busy page</title><style>@keyframes s{to{transform:rotate(360deg)}}#spin{width:60px;height:60px;background:#c22;animation:s 1s linear infinite}</style></head><body><button id="go" onclick="document.getElementById('out').textContent='Busy pressed'">Go</button><div id="spin"></div><p id="out" role="status"></p><script>setInterval(()=>{document.title='Busy page'},200)</script></body></html>"##).unwrap();
    let (endpoint, child) = start_own().await.expect("the browser starts");
    let mut b = Browser::connect(&endpoint, true, child).await.expect("it connects");
    b.looks.pointer = true;

    // A tab LS Code opens is in the background: the window shows the browser's first tab.
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "open", "url": "page.html" }] })).await;
    assert!(ok, "{t}");
    assert!(!b.showing_now().await, "a tab in the background is not showing");
    // So nothing is drawn in it and nothing is waited for: the work is as fast as without a pointer.
    let began = std::time::Instant::now();
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "click", "name": "Alpha" }, { "do": "click", "name": "Far away" }, { "do": "scroll", "to": "top" }] })).await;
    println!("three steps in the background took {:?}", began.elapsed());
    assert!(ok && t.contains("Clicked ["), "{t}");
    assert_no_background_pointer(&b).await;

    // A page that changes all the time is told from one that is showing, too.
    let (ok, _) = run(&mut b, json!({ "steps": [{ "do": "open", "url": "busy.html", "new_tab": true }] })).await;
    assert!(ok);
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    assert!(!b.showing_now().await, "a busy page in the background is not showing either");
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "click", "name": "Go" }] })).await;
    assert!(ok && t.contains("Busy pressed"), "{t}");
    assert_no_background_pointer(&b).await;

    // The tab is brought to the front, as when the user clicks it: now it is showing, and the
    // pointer is drawn. (Where the screen cannot be read, a tab among the others is never known to
    // be showing: it stays without a pointer, and that is all.)
    let reads_screen = cfg!(windows) && std::env::var_os("LSCODE_BROWSER_NO_TITLES").is_none();
    let (ok, _) = run(&mut b, json!({ "steps": [{ "do": "show" }] })).await;
    assert!(ok);
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(b.showing_now().await, reads_screen, "the tab in front is showing, where that can be told");
    let (ok, _) = run(&mut b, json!({ "steps": [{ "do": "click", "name": "Go" }] })).await;
    assert!(ok);
    let s = b.pointer_state().await;
    println!("in front: {s}");
    if reads_screen {
        assert!(s["on"] == true && tip_is_on(&b, "go").await, "{s}");
    } else {
        assert!(s == Value::Null || s["on"] == false, "{s}");
    }

    // The other tab went to the background when this one came forward.
    let busy = b.current().unwrap();
    let (ok, _) = run(&mut b, json!({ "steps": [{ "do": "use_tab", "tab": busy - 1 }] })).await;
    assert!(ok);
    assert!(!b.showing_now().await, "the tab behind it is not showing");

    // An AI with a window of its own: its tab is the one that window shows.
    b.looks.window = true;
    let (ok, _) = run(&mut b, json!({ "steps": [{ "do": "open", "url": "second.html", "new_tab": true }] })).await;
    assert!(ok);
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(b.own_window().is_some() && b.showing_now().await, "the tab in the AI's own window is showing");
    let began = std::time::Instant::now();
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "click", "name": "Second button" }] })).await;
    println!("a click with the pointer, in a window on the screen, took {:?}", began.elapsed());
    assert!(ok && t.contains("Second pressed"), "{t}");
    assert!(tip_is_on(&b, "s").await);
    // A picture of the whole page, taken while the pointer is on it, to be looked at by a person.
    b.looks.pointer = false;
    let steps = parse_steps(&json!({ "do": "screenshot" })).unwrap();
    let (_, _, pictures) = b.run(&steps, &home).await;
    b.looks.pointer = true;
    if let (Some((file, _)), Some(to)) = (pictures.first(), std::env::var_os("LSCODE_POINTER_SHOT")) {
        let _ = std::fs::copy(file, to);
    }
    // Minimized, the window shows nothing.
    b.minimize_own_window(true).await;
    tokio::time::sleep(std::time::Duration::from_millis(700)).await;
    assert!(!b.showing_now().await, "a minimized window is not showing");
    b.minimize_own_window(false).await;

    drop(b);
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    let _ = std::fs::remove_dir_all(&home);
}

/// A checkout, put into a page that has no address of its own, so that (unlike a page on this
/// computer) its sensitive steps are held: paying buttons of every kind, secret fields, a form sent
/// by Enter, a button in a shadow root, one in a frame from the same site, and a frame from another.
const CHECKOUT_PAGE: &str = r##"<style>.btn{cursor:pointer;display:inline-block;padding:8px;border:1px solid #999}</style>
<h1>Checkout</h1>
<form id="checkout" onsubmit="event.preventDefault();log('ORDER PLACED')">
<label>Email <input name="email" value="a@b.c"></label>
<label>Code we sent <input id="code" autocomplete="one-time-code" inputmode="numeric"></label>
<label>Card <input id="cardno" autocomplete="billing cc-number"></label>
<button id="pay" type="submit">Pay now</button>
</form>
<form id="find" onsubmit="event.preventDefault();log('Searched for '+document.getElementById('q').value)"><label>Find <input id="q"></label><button>Search</button></form>
<textarea id="note" aria-label="Note"></textarea>
<div class="btn" id="divpay">Place order</div>
<button id="cp">Complete payment</button>
<button id="del">Yes, delete my account</button>
<button id="lock"><span>lock</span> Pay $49.00</button>
<input type="image" id="img" alt="Pay with card" width="90" height="24">
<div id="host"></div>
<iframe id="fr" width="200" height="50"></iframe>
<iframe id="away" src="data:text/html,<input aria-label='Card number'>" width="200" height="50"></iframe>
<p id="out" role="status"></p>"##;

/// What the checkout page does: it logs what happens on it, and fills its shadow root and its frame
/// from the same site (an empty frame the page writes into, as pages make them).
const CHECKOUT_SCRIPT: &str = r##"(()=>{document.title='Checkout';
const out=[];window.log=s=>{out.push(s);document.getElementById('out').textContent=out.join(' | ')};
document.getElementById('divpay').addEventListener('click',()=>log('ORDER PLACED via div'));
for(const id of ['cp','del','lock','img'])document.getElementById(id).addEventListener('click',e=>{e.preventDefault();log(id+' pressed')});
const sr=document.getElementById('host').attachShadow({mode:'open'});sr.innerHTML='<button>Pay securely</button>';sr.querySelector('button').onclick=()=>log('SHADOW PAY');
document.getElementById('fr').contentDocument.body.innerHTML='<button>Buy now</button>';
return document.querySelectorAll('button').length})()"##;

/// What the checkout page has logged of what happened on it.
async fn logged(b: &Browser) -> String {
    b.ask("document.getElementById('out').textContent").await.as_str().unwrap_or("").to_string()
}

#[tokio::test]
async fn sensitive_steps_are_held_however_the_model_reaches_them() {
    if crate::design_render::find_browser().is_none() {
        eprintln!("skipped: no browser on this computer");
        return;
    }
    let home = scratch("sensitive-test");
    let (endpoint, child) = start_own().await.expect("the browser starts");
    let mut b = Browser::connect(&endpoint, true, child).await.expect("it connects");
    assert!(!b.sensitive_off, "sensitive steps are held until the user switches that off");
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "open", "url": "about:blank" }] })).await;
    assert!(ok, "{t}");
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "js", "code": format!("document.body.innerHTML={};1", json!(CHECKOUT_PAGE)) }, { "do": "js", "code": CHECKOUT_SCRIPT }] })).await;
    assert!(ok && t.contains("The script returned:\n5"), "the checkout page is set up: {t}");
    let (ok, page) = run(&mut b, json!({ "steps": [{ "do": "read", "all": true }] })).await;
    // An image button is named by its alt text, as a person using a screen reader hears it.
    assert!(ok && page.contains("button \"Pay with card\"") && page.contains("button \"Buy now\"") && page.contains("button \"Pay securely\""), "{page}");
    let n = |what: &str| number(&page, what);
    let (pay, email, code, card, q, note) = (n("button \"Pay now\""), n("textbox \"Email\""), n("textbox \"Code we sent\""), n("textbox \"Card\""), n("textbox \"Find\""), n("textbox \"Note\""));

    // Every way to a paying button or into a secret field waits for the user's yes, and nothing happens on the page.
    let cases = [
        (json!({ "do": "press", "ref": pay, "key": "Enter" }), "press \"Pay now\" on this page"),
        (json!({ "do": "press", "ref": pay, "key": "Space" }), "press \"Pay now\""),
        (json!({ "do": "type", "ref": pay, "text": "x" }), "press \"Pay now\""),
        (json!({ "do": "type", "ref": email, "text": "a@b.c", "submit": true }), "press \"Pay now\" on this page (Enter in a field of its form presses it)"),
        (json!({ "do": "press", "ref": email, "key": "Enter" }), "Enter in a field of its form"),
        (json!({ "do": "click", "ref": n("clickable \"Place order\"") }), "press \"Place order\""),
        (json!({ "do": "click", "ref": n("Complete payment") }), "press \"Complete payment\""),
        (json!({ "do": "click", "ref": n("Yes, delete my account") }), "press \"Yes, delete my account\""),
        (json!({ "do": "click", "ref": n("Pay $49.00") }), "Pay $49.00"),
        (json!({ "do": "click", "ref": n("Pay with card") }), "press \"Pay with card\""),
        (json!({ "do": "type", "ref": code, "text": "123456" }), "type a one-time code"),
        (json!({ "do": "press", "ref": code, "key": "ctrl+v" }), "type a one-time code"),
        (json!({ "do": "type", "ref": card, "text": "4242 4242 4242 4242" }), "type payment or bank details"),
        (json!({ "do": "press", "ref": card, "key": "4" }), "type payment or bank details"),
    ];
    for (step, what) in cases {
        let (ok, t) = run(&mut b, json!({ "steps": [step.clone()] })).await;
        let held = b.pending.take();
        assert!(!ok && held.as_ref().is_some_and(|(_, w)| w.contains(what)), "{step} -> {held:?}\n{t}");
        assert_eq!(logged(&b).await, "", "{step}: nothing happened on the page");
    }
    assert_eq!(b.ask("document.getElementById('cardno').value+document.getElementById('code').value").await, json!(""), "nothing was typed");

    // A key with no ref goes to whatever has the keyboard: a button in a shadow root, one in a frame
    // from the same site, or a frame from another site that cannot be looked into.
    b.ask("document.getElementById('host').shadowRoot.querySelector('button').focus()").await;
    let (ok, _) = run(&mut b, json!({ "steps": [{ "do": "press", "key": "Enter" }] })).await;
    let held = b.pending.take();
    assert!(!ok && held.as_ref().is_some_and(|(_, w)| w.contains("press \"Pay securely\"")), "{held:?}");
    let inner = b.ask("(()=>{const f=document.getElementById('fr');f.focus();f.contentDocument.querySelector('button').focus();return document.activeElement.id+':'+f.contentDocument.activeElement.textContent})()").await;
    assert_eq!(inner, json!("fr:Buy now"));
    let (ok, _) = run(&mut b, json!({ "steps": [{ "do": "press", "key": "Return" }] })).await;
    let held = b.pending.take();
    assert!(!ok && held.as_ref().is_some_and(|(_, w)| w.contains("press \"Buy now\"")), "{held:?}");
    b.ask("document.getElementById('away').focus()").await;
    let (ok, _) = run(&mut b, json!({ "steps": [{ "do": "press", "key": "ctrl+v" }] })).await;
    let held = b.pending.take();
    assert!(!ok && held.as_ref().is_some_and(|(_, w)| w.contains("inside a frame from another site")), "{held:?}");
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "press", "key": "Tab" }] })).await;
    assert!(ok && b.pending.is_none(), "moving on is not held: {t}");
    assert_eq!(logged(&b).await, "", "nothing happened on the page");

    // What is not sensitive goes ahead as before: a search sent with Enter, a new line in a text
    // area, an ordinary field typed into, and keys that only move about in a secret field.
    for step in [
        json!({ "do": "type", "ref": q, "text": "shoes", "submit": true }),
        json!({ "do": "press", "ref": note, "key": "Enter" }),
        json!({ "do": "type", "ref": email, "text": "x@y.z" }),
        json!({ "do": "press", "ref": card, "key": "Tab" }),
        json!({ "do": "press", "ref": code, "key": "Backspace" }),
        json!({ "do": "press", "ref": pay, "key": "Escape" }),
    ] {
        let (ok, t) = run(&mut b, json!({ "steps": [step.clone()] })).await;
        assert!(ok && b.pending.is_none(), "{step}: {t}");
    }
    assert_eq!(logged(&b).await, "Searched for shoes");

    // The user's yes lets the held step through, once: the Enter that was held places the order.
    b.approved = true;
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "press", "ref": pay, "key": "Enter" }] })).await;
    assert!(ok && b.pending.is_none() && !b.approved, "{t}");
    assert!(logged(&b).await.ends_with("ORDER PLACED"), "{}", logged(&b).await);
    let (ok, _) = run(&mut b, json!({ "steps": [{ "do": "press", "ref": pay, "key": "Enter" }] })).await;
    assert!(!ok && b.pending.take().is_some(), "a yes is for one step only");

    // Switched off in Settings, nothing is held.
    b.sensitive_off = true;
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "click", "ref": n("Complete payment") }] })).await;
    assert!(ok && b.pending.is_none() && logged(&b).await.ends_with("cp pressed"), "{t}");

    drop(b);
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    let _ = std::fs::remove_dir_all(&home);
}

/// A page that says which file its field was given, and how big it is, the moment it gets it
/// (as a page that sends the file on at once would have it).
const UPLOAD_PAGE: &str = r##"<h1>Send us a file</h1><label>Attachment <input type="file" id="f"></label><p id="out" role="status"></p>"##;
const UPLOAD_SCRIPT: &str = r##"(()=>{document.getElementById('f').addEventListener('change',e=>{const f=e.target.files[0];document.getElementById('out').textContent=f?f.name+' '+f.size:''});return 1})()"##;

/// Runs the steps with `cwd` as the project folder.
async fn run_in(b: &mut Browser, steps: Value, cwd: &std::path::Path) -> (bool, String) {
    let steps = parse_steps(&steps).expect("valid steps");
    let (ok, text, _) = b.run(&steps, cwd).await;
    println!("--- {}\n{text}\n", if ok { "ok" } else { "FAILED" });
    (ok, text)
}

#[tokio::test]
async fn a_file_that_is_not_the_project_s_reaches_a_site_only_with_a_yes() {
    if crate::design_render::find_browser().is_none() {
        eprintln!("skipped: no browser on this computer");
        return;
    }
    let home = scratch("upload-hold-test");
    // The project is a worker's copy in LS Code's folder, so all of it is cleaned up with the home.
    let proj = home.join("worktrees").join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::write(proj.join("photo.txt"), "a photo").unwrap();
    std::fs::write(proj.join(".env"), "API_KEY=fake-test-value").unwrap();
    std::fs::write(home.join("auth.json"), "{\"token\":\"fake\"}").unwrap();
    let outside = std::env::temp_dir().join(format!("lscode-upload-outside-{}.txt", std::process::id()));
    std::fs::write(&outside, "not the project's").unwrap();
    let outside_name = outside.file_name().unwrap().to_string_lossy().to_string();

    let (endpoint, child) = start_own().await.expect("the browser starts");
    let mut b = Browser::connect(&endpoint, true, child).await.expect("it connects");
    assert!(!b.sensitive_off && !b.guard_off, "the hold and the guard are on until the user switches them off");
    let (ok, t) = run_in(&mut b, json!({ "steps": [{ "do": "open", "url": "about:blank" }] }), &proj).await;
    assert!(ok, "{t}");
    let (ok, t) = run_in(&mut b, json!({ "steps": [{ "do": "js", "code": format!("document.body.innerHTML={};1", json!(UPLOAD_PAGE)) }, { "do": "js", "code": UPLOAD_SCRIPT }] }), &proj).await;
    assert!(ok, "the page is set up: {t}");
    let (ok, page) = run_in(&mut b, json!({ "steps": [{ "do": "read", "all": true }] }), &proj).await;
    assert!(ok, "{page}");
    let field = number(&page, "no file chosen");
    // What the page was given (it says so in #out, as the checkout page logs there).
    let got = logged;
    let upload = |path: &std::path::Path| json!({ "steps": [{ "do": "upload", "ref": field, "path": path.to_string_lossy() }] });

    // An ordinary file of the project goes ahead, as before.
    let (ok, t) = run_in(&mut b, upload(&proj.join("photo.txt")), &proj).await;
    assert!(ok && b.pending.is_none() && got(&b).await == "photo.txt 7", "{t}");

    // A file of secrets, one from outside the project, and one of LS Code's own wait for a yes,
    // named with the reason, and the page gets nothing.
    for (path, what) in [
        (proj.join(".env"), "give the file .env to this page (its name says it holds secrets".to_string()),
        (outside.clone(), format!("{outside_name} to this page (it is not in the project folder)")),
        (home.join("auth.json"), "auth.json to this page (it is one of LS Code's own files".to_string()),
    ] {
        let (ok, t) = run_in(&mut b, upload(&path), &proj).await;
        let held = b.pending.take();
        assert!(!ok && held.as_ref().is_some_and(|(_, w)| w.contains(&what)), "{} -> {held:?}\n{t}", path.display());
        assert_eq!(got(&b).await, "photo.txt 7", "{}: the page got nothing", path.display());
    }
    // On Windows a name with dots or spaces at its end, or `::$DATA` after it, opens the file
    // itself, in the browser too: `server.pem.` would hand the page the key in `server.pem`.
    if cfg!(windows) {
        std::fs::write(proj.join("server.pem"), "-----BEGIN PRIVATE KEY----- fake").unwrap();
        for name in ["server.pem.", "server.pem ", "server.pem::$DATA"] {
            let (ok, t) = run_in(&mut b, upload(&proj.join(name)), &proj).await;
            let held = b.pending.take();
            // (A step's words lose their spaces at the end before it runs.)
            let shown = format!("give the file {} to this page (its name says it holds secrets", name.trim_end());
            assert!(!ok && held.as_ref().is_some_and(|(_, w)| w.contains(&shown)), "{name:?} -> {held:?}\n{t}");
            assert_eq!(got(&b).await, "photo.txt 7", "{name:?}: the page got nothing");
        }
    }

    // The user's yes lets the held file through, once.
    b.approved = true;
    let (ok, t) = run_in(&mut b, upload(&outside), &proj).await;
    assert!(ok && b.pending.is_none() && !b.approved && got(&b).await == format!("{outside_name} 17"), "{t}");
    let (ok, _) = run_in(&mut b, upload(&proj.join(".env")), &proj).await;
    assert!(!ok && b.pending.take().is_some(), "a yes is for one step only");

    // With the hold switched off, other files go, but the guard still holds a file of keys.
    b.sensitive_off = true;
    let (ok, t) = run_in(&mut b, upload(&proj.join(".env")), &proj).await;
    assert!(ok && b.pending.is_none() && got(&b).await == ".env 23", "{t}");
    let (ok, t) = run_in(&mut b, upload(&home.join("auth.json")), &proj).await;
    let held = b.pending.take();
    assert!(!ok && held.as_ref().is_some_and(|(_, w)| w.contains("LS Code's own")), "{held:?}\n{t}");
    assert_eq!(got(&b).await, ".env 23");
    // With the guard off too (or with full access), nothing is held.
    b.guard_off = true;
    let (ok, t) = run_in(&mut b, upload(&home.join("auth.json")), &proj).await;
    assert!(ok && b.pending.is_none() && got(&b).await == "auth.json 16", "{t}");

    drop(b);
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    let _ = std::fs::remove_file(&outside);
    let _ = std::fs::remove_dir_all(&home);
}
