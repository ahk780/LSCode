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
    assert_eq!(b.pointer_state().await, Value::Null, "no pointer was put on the page");

    // A page that changes all the time is told from one that is showing, too.
    let (ok, _) = run(&mut b, json!({ "steps": [{ "do": "open", "url": "busy.html", "new_tab": true }] })).await;
    assert!(ok);
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    assert!(!b.showing_now().await, "a busy page in the background is not showing either");
    let (ok, t) = run(&mut b, json!({ "steps": [{ "do": "click", "name": "Go" }] })).await;
    assert!(ok && t.contains("Busy pressed"), "{t}");
    assert_eq!(b.pointer_state().await, Value::Null);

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
