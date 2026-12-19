# Agents 畫面

人在這裡註冊 agent、查看輪詢狀態、換 API key 和撤銷。
屬於 epic #3，本畫面是 #12。設計是 Claude Design「Ember Design」的 Desktop-Agents、Phone-Agents、Phone-Agents-New、States 和 Theme。
程式在 `crates/ember-ui/src/workspace/agents.rs` 和 `confirm.rs`，樣式在 `examples/hub/public/css/agents.css`。

## 版面

- 標題列右側是 Refresh。
- 寬度 861px 以上時，「Register New Agent」表單直接顯示在清單上方。
- 860px 以下只顯示清單和「New Agent」按鈕；表單是全螢幕對話框。
- 一次性 API key 的橫幅在表單和清單上方。
- agent 卡片排成格狀。Revoked 的卡片沒有操作按鈕。

## 狀態

| 狀態 | 畫面 |
|---|---|
| 第一次載入、按 Refresh | 骨架列 |
| 沒有 agent | `No agents registered yet.` |
| 載入失敗 | `Could not load agents.` 和 Retry。已載入的 agent 保留 |
| 建立送出中 | 按鈕顯示 `Creating...`，重複按下不會再送出 |

## 表單

- 名稱空白時，`Agent name is required.` 顯示在欄位下方，不送出請求。
- API 因名稱回 400 時，訊息顯示在名稱欄位下方。
- 其他錯誤顯示在表單內（手機的全螢幕表單會蓋住頂端橫幅）。
- 失敗時保留輸入，可以再送出。成功後清空欄位，手機關閉表單。

## 換 key 和撤銷

- 兩個操作都先開確認對話框，標題寫 agent 名稱和 `@slug`。
- 對象在開啟對話框時固定下來。清單在確認期間更新或重新排序，仍作用在同一個 agent。
- Cancel、Escape 或點背景會關閉，不送出任何請求。
- 送出中，確認按鈕和 Cancel 停用，重複按下不會再送出。
- 失敗時對話框保持開啟，顯示原因，可以再按一次。
- 對話框關閉後，焦點回到原來的按鈕；按鈕已不存在時移到畫面標題。

## API key

- 只在建立或換 key 成功後顯示一次。只存在記憶體，不寫進 log、網址或 storage。
- 按「I Saved It (Dismiss)」、切換到其他畫面或登出時，從畫面和狀態清掉。撤銷同一個 agent 時也清掉。
- 回覆到達前使用者已離開 Agents 畫面時，丟棄 key，並提示要換 key 才能取得新的。登出後到達的回覆整個丟棄。
- 「Copy」把 key 寫到剪貼簿。失敗時在橫幅內提示，並請使用者自己選取複製。

## 重要決定

- **較舊的清單回應會丟棄**，做法和 Tasks 相同（見 `tasks.md`）。
- **確認畫面用原生 `<dialog>` 的 modal 模式**（weave-surface `dialog`）：焦點限制在內、背景停用、Escape 可關閉。
- **手機和桌面共用同一個表單 DOM**，由 CSS 決定是行內或全螢幕，欄位 id 不會重複。

## 和定案設計的差異

以下等使用者確認。

| 差異 | 原因 |
|---|---|
| 換 key 也有確認對話框 | #12 的任務要求；舊 key 會立刻失效 |
| key 橫幅多一個 Copy 按鈕 | 需要複製和複製失敗的提示 |
| 欄位沒有內容且未聚焦時，標籤在框內，看不到 placeholder | weave-surface text field 的預設行為 |
| 「Last polled」等資料依實際內容 | 設計是範例資料 |
