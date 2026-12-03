//! A fetched page made ready to hand the browser as content: a `<base>` of
//! its checked address ahead of everything the page wrote, so its relative
//! addresses resolve as they would at that address, while the browser never
//! navigates there.
//!
//! A page's scripts may still try to leave (set `location`, submit a form,
//! open a window, refresh, or open the document again). The browser refuses
//! every document request, but Chrome then shows its own error page in place
//! of the page. So the page is made inert first ([`with_base`]: its refresh
//! tags taken out, a content policy that loads no frame and submits no form,
//! and a guard script that runs before any of the page's), and a render that
//! is not the document we sent is refused ([`left_page`]): our base carries a
//! fresh random value no other document can know, and the rendered document
//! is parsed to find it.

#[cfg(test)]
mod test;

use scraper::{CaseSensitivity, ElementRef, Html};
use url::Url;

/// The attribute on our `<base>` that carries the document's own random
/// value, so a render of any other document (the browser's error page, a
/// page it navigated to) is told apart from ours.
const NONCE_ATTRIBUTE: &str = "data-amg-render";

/// The content policy a page renders under: no frame loads and no form
/// submits. Nothing else is limited, so the page's own scripts, styles,
/// fonts and images load as they would.
const GUARD_POLICY: &str = "frame-src 'none'; form-action 'none'";

/// The script that runs before any of the page's. Opening a window,
/// submitting a form and following a link do nothing; the document cannot
/// be opened again (`document.open`, and `write`/`writeln` once it has
/// loaded, which would open it), and these are fixed so the page cannot put
/// them back; a navigation the browser lets the page cancel is cancelled.
/// Setting `location` cannot be stopped from a script (Chrome does not let
/// it be redefined), so a page that tries is stopped at its unload where the
/// browser allows it, and [`left_page`] refuses the render where it does
/// not.
const GUARD_SCRIPT: &str = "(()=>{const no=()=>null,fix=(o,n,v)=>{try{Object.defineProperty(o,n,\
{value:v,writable:false,configurable:false})}catch(e){}};fix(window,\"open\",no);\
const D=Document.prototype,w=D.write,wl=D.writeln;fix(D,\"open\",function(){return this});\
fix(D,\"write\",function(...a){if(this.readyState===\"loading\")return w.apply(this,a)});\
fix(D,\"writeln\",function(...a){if(this.readyState===\"loading\")return wl.apply(this,a)});\
const F=HTMLFormElement.prototype;fix(F,\"submit\",function(){});fix(F,\"requestSubmit\",function(){});\
addEventListener(\"submit\",e=>e.preventDefault(),true);\
addEventListener(\"click\",e=>{const a=e.target&&e.target.closest&&e.target.closest(\"a[href],area[href]\");\
if(a&&!(a.getAttribute(\"href\")||\"\").startsWith(\"#\"))e.preventDefault()},true);\
if(window.navigation)navigation.addEventListener(\"navigate\",e=>{\
if(e.cancelable&&!(e.destination&&e.destination.sameDocument))e.preventDefault()});\
addEventListener(\"beforeunload\",()=>{setTimeout(()=>{try{window.stop()}catch(e){}},0)})})();";

/// A fresh, unguessable value for one document's base. It is a secret for
/// the length of one render, not an id, so it is fully random rather than
/// time ordered (as [`super::outline::new_mark`]).
fn new_nonce() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// `html` behind our own start: `<!doctype html><html><head><base
/// href="{url}" data-amg-render="{fresh value}"><meta charset="utf-8">`,
/// then the guard's content policy and script. The page is not parsed: only
/// a leading byte order mark and a leading doctype are taken off, and its
/// refresh tags are taken out. A browser folds the page's own `<html>` and
/// `<head>` into ours, and the first `<base>` is the one that counts, so ours
/// wins whatever the page holds (comments, templates, scripts or attributes
/// that look like a head), and our guard runs before any script the page
/// wrote.
pub fn with_base(html: &str, url: &Url) -> String {
    let href = escaped(url.as_str());
    let page = html.strip_prefix('\u{feff}').unwrap_or(html);
    let page = lazy_regex::regex!(r"(?i)^\s*<!doctype[^>]*>")
        .find(page)
        .and_then(|doctype| page.get(doctype.end()..))
        .unwrap_or(page);
    let page = without_refresh(page);
    let nonce = new_nonce();
    format!(
        "<!doctype html><html><head><base href=\"{href}\" {NONCE_ATTRIBUTE}=\"{nonce}\">\
        <meta charset=\"utf-8\">\
        <meta http-equiv=\"Content-Security-Policy\" content=\"{GUARD_POLICY}\">\
        <script>{GUARD_SCRIPT}</script>{page}"
    )
}

fn escaped(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// `html` without its `<meta http-equiv="refresh">` tags, which would send
/// the browser elsewhere as soon as the page loads.
pub fn without_refresh(html: &str) -> std::borrow::Cow<'_, str> {
    lazy_regex::regex!(r#"(?is)<meta\b[^>]*?\bhttp-equiv\s*=\s*["']?\s*refresh\b[^>]*>"#)
        .replace_all(html, "")
}

/// The address and the random value our start in `sent` carries. `sent` is
/// a document [`with_base`] made, so they are read from its fixed start
/// only, never from anything the page wrote.
fn ours(sent: &str) -> Option<(String, &str)> {
    let (_, href, nonce) = lazy_regex::regex_captures!(
        r#"^<!doctype html><html><head><base href="([^"]*)" data-amg-render="([0-9a-f]{32})">"#,
        sent
    )?;
    Some((
        href.replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&amp;", "&"),
        nonce,
    ))
}

/// The address the base of a document [`with_base`] made names.
pub fn base_of(sent: &str) -> Option<String> {
    ours(sent).map(|(href, _)| href)
}

fn element_named<'a>(parent: ElementRef<'a>, name: &str) -> Option<ElementRef<'a>> {
    parent
        .children()
        .filter_map(ElementRef::wrap)
        .find(|child| child.value().name() == name)
}

/// Whether the browser drew some document other than the one it was handed
/// (`sent`, made by [`with_base`]): Chrome's own error page for a navigation
/// it refused, a page it went to, or anything else that replaced ours. The
/// rendered document is parsed as a browser would, and it is ours only when
/// the first `<base>` in it (the one that counts), in its head, is ours:
/// our address and our document's own random value, which no other document
/// can know.
///
/// The page's own scripts can read the value and rewrite their own document
/// around it (`innerHTML`, a `javascript:` address). That is still the
/// document we sent, showing content the page itself made, as any render
/// does; this check is for a different document taking its place, never for
/// what the page draws.
pub fn left_page(rendered: &str, sent: &str) -> bool {
    let Some((href, nonce)) = ours(sent) else {
        return true;
    };
    let html = Html::parse_document(rendered);
    let root = html.root_element();
    let error_page = root
        .descendants()
        .filter_map(ElementRef::wrap)
        .any(|element| {
            let value = element.value();
            value.attr("id") == Some("main-frame-error")
                || (value.name() == "body"
                    && value.has_class("neterror", CaseSensitivity::AsciiCaseInsensitive))
        });
    if error_page {
        return true;
    }
    let first_base = root
        .descendants()
        .filter_map(ElementRef::wrap)
        .find(|element| element.value().name() == "base");
    let in_head = first_base
        .and_then(|base| base.parent())
        .and_then(ElementRef::wrap)
        .is_some_and(|parent| {
            parent.value().name() == "head"
                && element_named(root, "head").is_some_and(|head| head.id() == parent.id())
        });
    let carries_ours = first_base.is_some_and(|base| {
        base.value().attr("href") == Some(href.as_str())
            && base.value().attr(NONCE_ATTRIBUTE) == Some(nonce)
    });
    !(in_head && carries_ours)
}

/// What is kept of a rendered page: the document without our guard and
/// without any content policy (ours or the page's, which would only block
/// an imported copy's own files), and our base without its random value.
/// Elements are found by what they are, never by a mark the page could
/// change; an import drops every script anyway.
pub fn kept_document(rendered: &str, sent: &str) -> String {
    let mut html = Html::parse_document(rendered);
    let doomed: Vec<_> = html
        .root_element()
        .descendants()
        .filter_map(ElementRef::wrap)
        .filter(|element| {
            let value = element.value();
            match value.name() {
                "meta" => value.attr("http-equiv").is_some_and(|kind| {
                    kind.trim().eq_ignore_ascii_case("content-security-policy")
                }),
                "script" => element.text().collect::<String>() == GUARD_SCRIPT,
                _ => false,
            }
        })
        .map(|element| element.id())
        .collect();
    for id in doomed {
        if let Some(mut node) = html.tree.get_mut(id) {
            node.detach();
        }
    }
    let kept = html.html();
    match ours(sent) {
        Some((_, nonce)) => kept.replace(&format!(" {NONCE_ATTRIBUTE}=\"{nonce}\""), ""),
        None => kept,
    }
}
