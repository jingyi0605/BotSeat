package com.botseat.android

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Color
import android.os.Handler
import android.os.Looper
import android.view.View
import android.webkit.JavascriptInterface
import android.webkit.WebResourceRequest
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import io.flutter.plugin.common.BinaryMessenger
import io.flutter.plugin.common.MethodChannel
import io.flutter.plugin.common.StandardMessageCodec
import io.flutter.plugin.platform.PlatformView
import io.flutter.plugin.platform.PlatformViewFactory

/**
 * Sandboxed native WebView PlatformView for Spec 016 `html-preview` / `html` chat blocks.
 * Injects BotSeat theme CSS variables and reports rendered content height back to Flutter.
 */
class HtmlPreviewPlatformViewFactory(
    private val messenger: BinaryMessenger,
) : PlatformViewFactory(StandardMessageCodec.INSTANCE) {
    override fun create(context: Context, viewId: Int, args: Any?): PlatformView {
        @Suppress("UNCHECKED_CAST")
        val params = args as? Map<String, Any?> ?: emptyMap()
        return HtmlPreviewPlatformView(context, messenger, viewId, params)
    }
}

@SuppressLint("SetJavaScriptEnabled")
private class HtmlPreviewPlatformView(
    context: Context,
    messenger: BinaryMessenger,
    viewId: Int,
    params: Map<String, Any?>,
) : PlatformView {
    private val mainHandler = Handler(Looper.getMainLooper())
    private val channel = MethodChannel(messenger, "com.botseat.mobile/html_preview_$viewId")
    private val webView: WebView = WebView(context)

    init {
        val rawHtml = params["html"] as? String ?: ""
        val themeCss = params["themeCss"] as? String ?: ""
        val isDark = params["isDark"] as? Boolean ?: false

        webView.setBackgroundColor(Color.TRANSPARENT)
        webView.isVerticalScrollBarEnabled = false
        webView.isHorizontalScrollBarEnabled = true

        webView.settings.apply {
            javaScriptEnabled = true
            domStorageEnabled = false
            allowFileAccess = false
            allowContentAccess = false
            useWideViewPort = true
            loadWithOverviewMode = true
            mixedContentMode = WebSettings.MIXED_CONTENT_NEVER_ALLOW
        }

        webView.addJavascriptInterface(HeightBridge(), "BotSeatPreview")
        webView.webViewClient = object : WebViewClient() {
            override fun shouldOverrideUrlLoading(view: WebView?, request: WebResourceRequest?): Boolean {
                // Keep preview self-contained; ignore in-frame navigations.
                return true
            }

            override fun onPageFinished(view: WebView?, url: String?) {
                reportHeightSoon()
            }
        }

        webView.loadDataWithBaseURL(
            "https://preview.botseat.invalid/",
            wrapDocument(rawHtml, themeCss, isDark),
            "text/html",
            "UTF-8",
            null,
        )
    }

    private fun reportHeightSoon() {
        val js = """
            (function(){
              var h = Math.max(
                document.body ? document.body.scrollHeight : 0,
                document.documentElement ? document.documentElement.scrollHeight : 0
              );
              if (h > 0 && window.BotSeatPreview) window.BotSeatPreview.reportHeight(h);
            })();
        """.trimIndent()
        webView.evaluateJavascript(js, null)
        mainHandler.postDelayed({ webView.evaluateJavascript(js, null) }, 300)
    }

    private inner class HeightBridge {
        @JavascriptInterface
        fun reportHeight(heightPx: Double) {
            if (heightPx.isFinite() && heightPx > 0) {
                mainHandler.post {
                    channel.invokeMethod("onHeight", heightPx)
                }
            }
        }
    }

    private fun wrapDocument(rawHtml: String, themeCss: String, isDark: Boolean): String {
        val trimmed = rawHtml.trim()
        val hasDoc = trimmed.startsWith("<!doctype", ignoreCase = true) || trimmed.startsWith("<html", ignoreCase = true)
        val baseStyle = """
            <meta name="viewport" content="width=device-width,initial-scale=1,maximum-scale=1">
            <style>
              :root { $themeCss color-scheme: ${if (isDark) "dark" else "light"}; }
              html, body {
                margin: 0;
                padding: 10px;
                background: transparent;
                color: var(--text-primary, ${if (isDark) "#f5f5f5" else "#1c1c1c"});
                font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
                font-size: 14px;
                line-height: 1.5;
                box-sizing: border-box;
                overflow-x: auto;
              }
              *, *::before, *::after { box-sizing: border-box; }
              img, svg, canvas, table { max-width: 100%; }
            </style>
        """.trimIndent()
        val resizeHook = """
            <script>
              (function(){
                function send(){
                  var h = Math.max(document.body ? document.body.scrollHeight : 0, document.documentElement ? document.documentElement.scrollHeight : 0);
                  if (h > 0 && window.BotSeatPreview) window.BotSeatPreview.reportHeight(h);
                }
                window.addEventListener('load', send);
                if (typeof ResizeObserver !== 'undefined' && document.body) {
                  new ResizeObserver(send).observe(document.body);
                }
                setTimeout(send, 80);
              })();
            </script>
        """.trimIndent()

        if (hasDoc) {
            return if (trimmed.contains("</head>", ignoreCase = true)) {
                trimmed
                    .replaceFirst(Regex("</head>", RegexOption.IGNORE_CASE), "$baseStyle</head>")
                    .replaceFirst(Regex("</body>", RegexOption.IGNORE_CASE), "$resizeHook</body>")
            } else {
                "$baseStyle$trimmed$resizeHook"
            }
        }
        return "<!doctype html><html><head><meta charset=\"utf-8\">$baseStyle</head><body>$trimmed$resizeHook</body></html>"
    }

    override fun getView(): View = webView

    override fun dispose() {
        mainHandler.removeCallbacksAndMessages(null)
        webView.stopLoading()
        webView.destroy()
    }
}
