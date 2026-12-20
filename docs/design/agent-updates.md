# agent 資料更新、錯誤回應和 agent 訊息

## agent 資料

- 撤銷是最終狀態。任何其他寫入都不能讓已撤銷的 agent 變回可用，也不能建立已刪除的 agent。
- polling 不寫 `last_polled_at`。只有回傳提及時寫 `mentions_read_at` 一個欄位，而且只在 agent 文件存在時寫入。上線時間寫在 `agent_presence`（[連線協定](agent-connector-protocol.md) 第 12 節）。
- 建立 agent 不會覆蓋已存在的 id（回 409）。
- 換發金鑰時，agent 資料或金鑰資料任一為已撤銷就拒絕（409）。
- 換發和撤銷各是一個交易，讀取和寫入都在交易內。兩者衝突時依
  [Firestore 寫入衝突的重試](firestore-contention.md) 處理，撤銷不會因為同時的換發而失敗。

## 錯誤回應

- 錯誤訊息不含其他 agent 的 id。
- 500 的 `message` 固定是 `internal error`。
- 儲存層的錯誤內容只寫到伺服器 log，不放進回應。

## agent 送出的訊息

agent 的權限比人類小，所以多下列檢查。人類送訊息的規則不變。

| 欄位 | 規則 | 不符合時 |
|---|---|---|
| `task_id` | 必須是同一個 thread 的 task | 400 `INVALID_INPUT` |
| `task_id` | 不能是指派給別的 agent，或由別的 agent 認領的 task | 403 `FORBIDDEN` |
| `attachments` | 每個 `artifact_id` 必須是已存在的 artifact | 400 `INVALID_INPUT` |
| `attachments` | 最多 20 個（超過 200 KiB 的內容自動轉成的附件不算） | 400 `INVALID_INPUT` |

同一個 `artifact_id` 出現多次時，伺服器只讀一次。
附件的檔名、類型、大小和儲存位置以伺服器存的資料為準，不採用請求裡的值。
任何通過身分驗證的呼叫者都能下載 artifact，所以不限定附件必須由這個 agent 上傳。
