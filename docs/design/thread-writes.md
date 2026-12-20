# 同時寫入同一個討論串

適用於新增訊息（`append_message`）、標為已讀（`mark_thread_read`）和修改討論串
（`update_thread`）。相關 issue：#76。

## 規則

- 每個寫入只寫自己改的欄位（欄位遮罩），不整份寫回。其他欄位，包括 `project_id` 和這一版不認得的欄位，維持原樣。
- 寫入一定要求討論串還在，不會重建已經不存在的討論串。
- 專案功能之前的討論串沒有 `project_id`，任何一種寫入都會補上 `default`。
- 預覽和 `last_message_at` 屬於最新的訊息，和寫入完成的順序無關。「最新」先比 `created_at`，
  時間相同時比訊息 id，id 較大的較新。`list_messages` 用同一個順序。
- Firestore 版把最新訊息的 id 存在討論串的 `last_message_id`。沒有這個欄位的舊資料，
  時間相同的新寫入會取代預覽。
- `updated_at` 只往後，不會退回。
- `unread_by` 只寫相關使用者自己的鍵。uid 在欄位路徑裡用反引號括起來，所以可以有 `.` 等字元。
- 記憶體版遵守相同的順序規則。

## 做法

| 寫入 | Firestore |
|---|---|
| 標為已讀 | 不讀取，只寫該使用者的鍵，條件是文件存在 |
| 新增訊息 | 讀討論串，在一次 commit 寫入訊息和欄位，條件是討論串的 `update_time` 沒變 |
| 修改討論串 | 讀討論串，寫入要求修改的欄位和 `updated_at`，條件同上 |

讀取不鎖文件。一開始的做法是在交易裡讀取，但多個 server 寫同一個討論串時會互相等鎖，
在 emulator 上一批寫入要數秒。現在輸的一方立刻收到 `FAILED_PRECONDITION`，重讀後再寫。

## 熱門討論串

- 同一個 server 對同一個討論串的寫入會排隊，一次一個，彼此不衝突。
- 不同 server 之間靠重試：最多 16 次，每次等待的上限是 200 毫秒，等待總和最多約 2.5 秒
  （其他寫入見 [Firestore 寫入衝突的重試](firestore-contention.md)）。次數用完回 `503 BUSY`，什麼都沒寫入。
- 在 emulator 上，10 個 server 同時寫 37 次全部成功；20 個 server 時有一部分回 `BUSY`。
