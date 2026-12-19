# Memories 畫面

人在這裡搜尋、新增和刪除共用記憶。
屬於 epic #3，本畫面是 #12。設計是 Claude Design「Ember Design」的 Desktop-Memories、Phone-Memories、Phone-Memories-New、States 和 Theme。
程式在 `crates/ember-ui/src/workspace/memories.rs` 和 `confirm.rs`，樣式在 `examples/hub/public/css/memories.css`。

## 版面

- 標題列右側是 Refresh。
- 搜尋欄、All／Shared 篩選和 Search 按鈕在同一列。
- 寬度 861px 以上時，「Add Shared Memory」表單直接顯示；860px 以下只顯示清單和「New Memory」按鈕，表單是全螢幕對話框。
- 記憶卡片排成格狀。agent 範圍的記憶顯示 `Agent: <slug>`，找不到 agent 時顯示 id。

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
- 取消、送出中停用、失敗重試和焦點行為和 `agents.md` 相同。

## 錯誤訊息

權限由 API 決定。畫面依狀態碼說明，並附上 API 的訊息：

| 回應 | 訊息 |
|---|---|
| 403 | 沒有權限做這個操作 |
| 404 | 已經不存在（清單會重新載入） |
| 409 | 內容已被別處改變或已存在，重新整理後再試 |
| 503 `BUSY` | 伺服器忙碌，稍後再試 |

標題、摘要和 tag 都當作純文字顯示。

## 和定案設計的差異

以下等使用者確認。

| 差異 | 原因 |
|---|---|
| 欄位沒有內容且未聚焦時，標籤在框內，看不到 placeholder | weave-surface text field 的預設行為 |
| 搜尋欄的清除／放大鏡圖示用瀏覽器預設 | weave-surface search text field |
