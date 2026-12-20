# Weave 升級的決定

目前版本：Weave v0.14.0（`bae4eee6471d7305e229b826cdd894c643b86a0d`）。

## 樣式表用內容 hash 檔名

`_layout.rs` 用 `asset("/css/….css")` 連結 `public/css/` 的樣式表，瀏覽器可以長期快取，新版本有新網址。

以下檔案**不能**用 `asset`，網址必須固定：

- `firebase-messaging-sw.js`：service worker 用固定網址註冊。
- `firebase-bridge.js`、`push-session.js`：以固定路徑互相匯入。
- `manifest.json`、`icon.svg`：已安裝的 PWA 和通知用固定網址找它們。

`examples/hub/tests/web_shell.rs` 檢查這兩條規則。

## 沒有採用

Suspense 串流、session、islands 的 `event_source`、靜態網站。Ember 的首頁在伺服器端不查詢資料，也沒有用到其他幾項。

## 寫入 signal 的時機

v0.14.0 起，在 `signal.with(…)` 或 `update` 的 closure 裡寫入其他 signal，effect 要等 closure 結束才執行。目前沒有任何 closure 寫入其他 signal。新增程式時不要依賴 closure 內的寫入立刻觸發 effect。

`<For>` 的項目移除後，它的 signal 就結束。`await` 或 timer 之後要用的值先複製。

## 部署

- 部署整個 package 資料夾（`weave-manifest.json` 和 hash 資料夾），`WEAVE_PKG_DIR` 指向它。
- `/_weave/<hash>/` 和 hash 檔名的樣式表回應 `immutable`；proxy 或 CDN 不要改寫 `cache-control`。
- 從乾淨狀態建置的 package 資料夾沒有上一版。部署前送出、還沒載入 WebAssembly 的頁面會拿到 404，重新載入即可恢復。
- release 建置的機器裝有 `wasm-opt`（binaryen）時，WebAssembly 會縮小。
