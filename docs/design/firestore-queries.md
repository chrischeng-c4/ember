# Firestore 的 collection group 查詢

collection group 查詢會搜尋所有同名的 collection，包括 subcollection。
`firestore-rs` 的 `FirestoreQueryCollection::Group` 只列出 collection 名稱，**還要呼叫 `all_descendants()`**。
沒有呼叫時，查詢只搜尋根層的 collection，而 Ember 的資料都在 subcollection 裡，結果永遠是空的（issue #25）。

程式裡只有下面兩個 collection group 查詢。

## 1. 提及 agent 的訊息

`list_recent_mentions`，用於 `GET /api/v1/agent/poll`。資料在 `threads/{threadId}/messages/{msgId}`。

| 項目 | 內容 |
|---|---|
| 條件 | `mentions` array-contains slug；有 `since` 時加上 `created_at` 的下限 |
| 排序 | `created_at` 由新到舊 |
| 上限 | `limit`（poll 用 50；0 表示不限） |
| index | composite，`COLLECTION_GROUP`：`mentions` CONTAINS、`created_at` DESCENDING |

排序、下限和上限都在 Firestore 執行，所以一次 poll 讀取的文件數不超過 `limit`，不會隨舊訊息增加。

### `since` 和時間格式

`created_at` 以 RFC 3339 字串儲存，小數秒的位數不固定。字串的順序在同一秒內可能和時間順序不同。
所以 Firestore 端的下限只用到秒（`since` 去掉小數秒，不含時區字尾），取回後再用時間比較 `created_at > since`。

上限在同一秒內的取捨依字串順序。只有超過 `limit` 則，而且邊界的訊息在同一秒時才有差別。

### 回傳內容

- 所有 thread 的訊息都會回傳，和本機的 `MemoryRepository` 相同。
- agent 自己的訊息如果提及自己，也會回傳（`MemoryRepository` 相同）。
- 超過 200 KiB 而轉成附件的訊息仍保留 `mentions`，`content` 是預覽文字，全文在附件裡。

### 目前的限制（API 行為，本次不改）

- 游標是 agent 的 `last_polled_at`，在查詢之前就更新。查詢失敗時（例如缺少 index），那段時間的提及之後不會再回傳。
- 上次 poll 之後超過 50 則提及時，只回傳最新的 50 則，其餘不會再回傳。
- `created_at` 在訊息寫入之前決定。剛好在兩者之間 poll 時，這則訊息可能不會回傳。

## 2. 依 token 刪除裝置

`delete_device_by_token` 用於移除 FCM 回報失效的 token；註冊裝置時也用同一個查詢移除舊紀錄（見 [notifications.md](notifications.md)）。資料在 `users/{uid}/devices/{deviceId}`。

| 項目 | 內容 |
|---|---|
| 條件 | `fcm_token` 等於 token |
| 排序和上限 | 無：同一個 token 在任何使用者底下的紀錄都要刪 |
| index | single-field，`COLLECTION_GROUP`：`devices.fcm_token` ASCENDING |

某一筆刪除失敗時，其他紀錄仍會刪除，然後回傳錯誤。

## index

設定在 `examples/hub/firestore.indexes.json`。

- Firestore 預設不建立 collection group scope 的自動 index，有條件或排序的 collection group 查詢必須自己建立
  （[Index overview](https://docs.cloud.google.com/firestore/native/docs/standard-index-overview)）。
- 單一欄位的 index 寫在 `fieldOverrides`。override 會取代該欄位的自動 index，
  所以要同時列出仍要保留的 collection scope index：ascending、descending、array-contains
  （[index 設定檔格式](https://firebase.google.com/docs/firestore/query-data/configure-indexes-json)）。

### 部署順序

先部署 index，等狀態成為可用，再部署 server。
index 還在建立時，查詢會失敗。

### 缺少 index 時

Firestore 回 `FAILED_PRECONDITION`。server 回 500 `INTERNAL`，並在 log 寫出 Firestore 的錯誤內容（其中有缺少的 index）。
不會回傳空清單。

Firestore Emulator 不檢查 index，所以 index 設定只能在真實專案上驗證。
