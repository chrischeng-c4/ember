# Memories 畫面

人在這裡搜尋、新增和刪除共用記憶。
屬於 epic #3，本畫面是 #12。設計是 Claude Design「Ember Design」的 Desktop-Memories、Phone-Memories、Phone-Memories-New、States 和 Theme。
程式在 `crates/ember-ui/src/workspace/memories.rs` 和 `confirm.rs`，樣式在 `examples/hub/public/css/memories.css`。

## 版面

- 標題列右側是 Refresh。
- 搜尋欄、All／Shared 篩選和 Search 按鈕在同一列。
- 寬度 861px 以上時，「Add Shared Memory」表單直接顯示；860px 以下只顯示清單和「New Memory」按鈕，表單是全螢幕對話框。
- 記憶卡片排成格狀。agent 自己的記憶顯示 `Agent: <slug>`，找不到 agent 時顯示 id。
- 共用記憶的標籤列最前面顯示建立者（見下一節）。

## 建立者

使用者在 2026-12-19 決定：共用記憶顯示建立者。版面依設計版本 1797691368-d013。

| 情況 | 標籤 |
|---|---|
| 目前登入的人 | `By You` |
| agents 清單裡有的 agent（含已撤銷） | `By <agent 名稱>` |
| 不在完整載入的清單裡 | `By another user` |
| 清單尚未載入或載入失敗 | `By another user or agent` |

- `created_by` 是 API 存的使用者 uid 或 agent id，沒有標記是哪一種。格式不能當依據（uid 可以是任何字串），所以只有「目前登入的人」和「清單裡的 agent」能確定。因此不顯示 `By an agent`：清單裡沒有時，無法知道它是 agent。
- agent 只會撤銷、不會刪除，清單 API 回傳全部，所以完整清單裡沒有的 id 當作人。剛建立、清單還沒更新的 agent 會短暫顯示 `By another user`，清單更新後改正。
- 記憶載入時，若共用記憶的建立者不是目前的人、也不在清單裡，重新載入一次 agents 清單，讓標籤更新。
- 不顯示 uid、email 或 agent id。agent 自己的記憶不重複顯示建立者。
- 名稱以純文字顯示，過長時換行。

## 狀態

| 狀態 | 畫面 |
|---|---|
| 第一次載入、Refresh、搜尋、換篩選 | 骨架列 |
| 沒有結果 | `No memories found.` |
| 載入失敗 | `Could not load memories.` 和 Retry。已載入的記憶保留 |
| 儲存送出中 | 按鈕顯示 `Saving...`，重複按下不會再送出 |

## 搜尋

- 按 Search、在搜尋欄按 Enter 或切換篩選時，才套用搜尋欄的文字。
- Firestore 訂閱觸發的重新載入沿用上次套用的文字，不會拿打到一半的字去查。
- 換條件之後，較早送出的回應一律丟棄。

## 新增

- 標題或摘要空白時，`Title is required.`、`Summary is required.` 顯示在各自欄位下方，不送出請求。
- 失敗時保留輸入，可以再送出。成功後清空欄位，手機關閉表單。離開 Memories 畫面後才回來的失敗，顯示在頂端橫幅。

## 刪除

- 先開確認對話框 `Delete this memory?`，內文寫出標題。
- 對象在開啟時固定下來（記憶 id），清單更新不會換成別筆。id 放進網址前會做 percent-encoding。
- 取消、送出中不可關閉、失敗重試、404 和焦點行為和 `agents.md` 相同。

## 錯誤訊息

權限由 API 決定。畫面依狀態碼說明，並附上 API 的訊息：

| 回應 | 訊息 |
|---|---|
| 403 | 沒有權限做這個操作 |
| 404 | 已經不存在（清單會重新載入；刪除時對話框關閉） |
| 409 | 內容已被別處改變或已存在，重新整理後再試 |
| 503 `BUSY` | 伺服器忙碌，稍後再試 |

標題、摘要和 tag 都當作純文字顯示。

## 和定案設計的差異

以下等使用者確認。

| 差異 | 原因 |
|---|---|
| 欄位沒有內容且未聚焦時，標籤在框內，看不到 placeholder | weave-surface text field 的預設行為 |
| 建立者分不出人或 agent 時顯示 `By another user or agent`；清單完整但沒有該 agent 時顯示 `By another user` | 使用者 2026-12-19 的決定與現有 API 資料 |
