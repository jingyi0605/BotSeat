//! Fixed, stateless HTML preview shell (`GET /api/html-shell`, accessible via `/api/v0/html-shell`).
//!
//! Serves a static document with an isolated opaque-origin CSP (`sandbox allow-scripts`, without
//! `allow-same-origin`) and a two-hop `postMessage` bridge (`bs-ready`, `bs-html`, `bs-height`,
//! `bs-link`). Never reads assets or user data.

use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};

/// Strict isolated CSP for the preview shell (Spec 016 §2.3.2).
pub const HTML_SHELL_CSP: &str = "sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline' https:; style-src 'unsafe-inline' https:; img-src https: data: blob:; font-src https: data:; connect-src https:; media-src https: data: blob:; frame-src 'self' data: blob:";

const HTML_SHELL_DOCUMENT: &str = r##"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>BotSeat HTML Preview Shell</title>
<style>
html, body {
  margin: 0;
  padding: 0;
  width: 100%;
  min-height: 80px;
  overflow: hidden;
  background: transparent;
}
#bs-stage {
  display: block;
  width: 100%;
  height: 160px;
  border: 0;
  background: transparent;
}
</style>
</head>
<body>
<iframe id="bs-stage" sandbox="allow-scripts" title="BotSeat HTML Preview Content"></iframe>
<script>
(function () {
  var MIN_HEIGHT = 80;
  var MAX_HEIGHT = 4000;
  var stage = document.getElementById("bs-stage");

  function clampHeight(v) {
    if (typeof v !== "number" || !isFinite(v)) return null;
    return Math.max(MIN_HEIGHT, Math.min(MAX_HEIGHT, Math.ceil(v)));
  }

  function isHttpUrl(url) {
    if (typeof url !== "string") return false;
    try {
      var parsed = new URL(url);
      return parsed.protocol === "http:" || parsed.protocol === "https:";
    } catch (_) {
      return false;
    }
  }

  function buildInnerBridgeScript() {
    return (
      "<script>(function(){" +
      "var lastH=0,timerId=0;" +
      "function measure(){" +
      "var b=document.body;" +
      "if(!b)return 80;" +
      "var r=b.getBoundingClientRect();" +
      "return Math.max(Math.ceil(r?r.height:0),b.offsetHeight||0,b.scrollHeight||0,80);" +
      "}" +
      "function sendHeight(){" +
      "timerId=0;var h=measure();" +
      "if(h!==lastH){lastH=h;window.parent.postMessage({type:'bs-height',height:h},'*');}" +
      "}" +
      "function schedule(){if(!timerId){timerId=setTimeout(sendHeight,16);}}" +
      "window.addEventListener('DOMContentLoaded',function(){sendHeight();" +
      "if(typeof ResizeObserver==='function'){" +
      "var ro=new ResizeObserver(schedule);" +
      "if(document.documentElement)ro.observe(document.documentElement);" +
      "if(document.body)ro.observe(document.body);" +
      "}" +
      "if(typeof MutationObserver==='function'&&document.documentElement){" +
      "new MutationObserver(schedule).observe(document.documentElement,{childList:true,subtree:true,attributes:true});" +
      "}" +
      "});" +
      "window.addEventListener('load',function(){sendHeight();setTimeout(sendHeight,150);setTimeout(sendHeight,500);});" +
      "window.addEventListener('resize',schedule);" +
      "document.addEventListener('click',function(e){" +
      "var el=e.target&&e.target.closest?e.target.closest('a[href]'):null;" +
      "if(!el)return;" +
      "var raw=el.getAttribute('href')||'';" +
      "if(!raw||raw.charAt(0)==='#')return;" +
      "try{var u=new URL(raw,location.href);" +
      "if(u.protocol==='http:'||u.protocol==='https:'){" +
      "e.preventDefault();e.stopPropagation();" +
      "window.parent.postMessage({type:'bs-link',url:u.href},'*');" +
      "}}catch(_){}" +
      "},true);" +
      "window.open=function(url){" +
      "if(typeof url==='string'&&/^https?:\\/\\//i.test(url)){" +
      "window.parent.postMessage({type:'bs-link',url:url},'*');" +
      "}return null;};" +
      "})();<" + "/script>"
    );
  }

  function sanitizeThemeCss(raw) {
    if (typeof raw !== "string") return "";
    return raw.replace(/<\/style/gi, "");
  }

  function wrapDocument(html, themeCss) {
    var baseStyle =
      "<style id=\"bs-base\">html,body{margin:0;padding:0;height:auto;box-sizing:border-box;background:transparent;" +
      "font-family:system-ui,-apple-system,BlinkMacSystemFont,'Segoe UI',sans-serif;}" +
      (themeCss ? ":root{" + sanitizeThemeCss(themeCss) + "}" : "") +
      "</style>";
    var inject = baseStyle + buildInnerBridgeScript();
    if (/<head[\s>]/i.test(html)) {
      return html.replace(/<head([^>]*)>/i, "<head$1>" + inject);
    }
    if (/<html[\s>]/i.test(html)) {
      return html.replace(/<html([^>]*)>/i, "<html$1><head>" + inject + "</head>");
    }
    return (
      "<!doctype html><html><head><meta charset=\"utf-8\">" +
      "<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">" +
      inject +
      "</head><body>" +
      html +
      "</body></html>"
    );
  }

  window.addEventListener("message", function (event) {
    var data = event.data;
    if (!data || typeof data !== "object") return;

    if (event.source === window.parent) {
      if (data.type === "bs-html" && typeof data.html === "string") {
        stage.srcdoc = wrapDocument(data.html, data.themeCss);
      }
      return;
    }

    if (stage && event.source === stage.contentWindow) {
      if (data.type === "bs-height") {
        var clamped = clampHeight(data.height);
        if (clamped !== null) {
          stage.style.height = clamped + "px";
          window.parent.postMessage({ type: "bs-height", height: clamped }, "*");
        }
      } else if (data.type === "bs-link" && isHttpUrl(data.url)) {
        window.parent.postMessage({ type: "bs-link", url: data.url }, "*");
      }
    }
  });

  window.parent.postMessage({ type: "bs-ready" }, "*");
})();
</script>
</body>
</html>
"##;

/// `GET /api/html-shell` (also reachable at `GET /api/v0/html-shell`).
pub async fn get_html_shell() -> Response {
    let mut resp = (StatusCode::OK, HTML_SHELL_DOCUMENT).into_response();
    let headers = resp.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(HTML_SHELL_CSP),
    );
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=3600"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    resp
}
