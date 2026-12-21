# Firestore 寫入衝突的重試

適用於建立 task（`create_task`）、記憶的寫入和刪除（`put_memory`、`update_memory`、`delete_memory`），
以及 agent 金鑰的換發和撤銷
（`rotate_agent_key`、`revoke_agent`，見 [agent 資料更新](agent-updates.md)）。相關 issue：#27。

## 為什麼會衝突

每次寫入是一個交易：讀文件、套用權限規則、寫回。兩個交易同時處理同一個 id 時，
讀取各自鎖住文件，寫入互相等待，最後 Firestore 回 `ABORTED`
（emulator 的訊息是 `Transaction lock timeout`）。

如果雙方用相同的間隔重試，下一次還是同時開始，可能一直撞到次數用完。

## 何時重試

只重試 Firestore 回報的衝突：`ABORTED`、`ALREADY_EXISTS`、`FAILED_PRECONDITION`。
後兩者表示寫入前文件已被別人改變，重讀一次就能得到正確結果。

交易因為鎖競爭而被關閉後，下一個請求可能回 `INVALID_ARGUMENT`
（`Transaction is invalid or closed`）。這也是衝突，什麼都沒寫入。

查詢缺少索引時 Firestore 也回 `FAILED_PRECONDITION`。那是部署問題，不是衝突，回 500。

伺服器存取 Firestore 被拒（`PERMISSION_DENIED`、`UNAUTHENTICATED`）也是部署問題：
回 500 `internal error` 並記 log，不回 403 或 401。

權限規則的拒絕（例如修改別人建立的共用記憶）不是衝突，不重試。
其他錯誤也不重試。

## 上限

- 最多嘗試 6 次。
- 每次等待 0 到上限之間的隨機時間；上限是 50、100、200、400、800 毫秒。
- 等待總和不到 1.6 秒。這不含 Firestore 本身等鎖的時間。

討論串的寫入用另一組上限，見 [同時寫入同一個討論串](thread-writes.md)。

## 回應碼

| 情況 | HTTP | `code` |
|---|---|---|
| 人指定的記憶 id 已被別人的私有記憶使用 | 409 | `CONFLICT` |
| agent 帶 `id`，記憶不存在或它看不到 | 404 | `NOT_FOUND` |
| 修改別人建立的共用記憶 | 403 | `FORBIDDEN` |
| 次數用完，什麼都沒寫入 | 503 | `BUSY` |

`BUSY` 和 `CONFLICT` 分開，呼叫端才知道同一個請求稍後可能成功。
CLI 和網頁都直接顯示回應裡的 `code` 和 `message`，不會自動重試。

## 交易一定要結束

呼叫端斷線時，HTTP server 會丟掉這個請求的 future，裡面的交易就不會結束。
所以 `ember_api::router` 的最外層讓每個請求在自己的 task 執行（`detach.rs`），
斷線後 handler 仍會跑完。請求本文沒送完時，讀取會失敗，handler 隨之結束；
任何請求最長 10 分鐘。

讀取失敗時要 rollback。`FirestoreTransaction` 被丟棄時不會自動 rollback，
文件會一直鎖到逾時，期間其他寫入都會失敗。

讀取或暫存寫入之後提早返回，也一樣要 rollback。做法是讓結束交易的地方只有一個：

- `create_task`：`stage_task` 做讀取和暫存寫入，`try_create_task` 依結果 commit 或 rollback。
- agent 的 key（`firestore_repo/agent_keys.rs`）：`end_tx` 依結果 commit 或 rollback。`try_create_agent`、`try_rotate_agent_key_between`、`try_revoke_agent_between`、`try_adopt_key`、`try_end_stale_key`、`try_backfill_key` 都只經過它結束交易。
- task 的寫入：`begin_task_tx` 在交易裡讀 task，任何錯誤都先 rollback。agent 的請求在交易開始前先檢查一次專案，交易內再檢查一次。
