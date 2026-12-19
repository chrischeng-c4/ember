# Tasks 畫面

人在這裡查看 agent 任務，並核准、拒絕或取消。
屬於 epic #3，本畫面是 #11。設計是 Claude Design「Ember Design」的 Desktop-Tasks、Phone-Tasks、States 和 Theme。
程式在 `crates/ember-ui/src/workspace/tasks.rs`，樣式在 `examples/hub/public/css/tasks.css`。

## 版面

- 待核准的任務排在最上面，每個任務佔一整列。寬度 1100px 以上時，任務資訊在左、核准內容在右；較窄時直向排列。
- 其他任務排成格狀，順序和 API 回傳的相同。
- 篩選：All、Needs Approval（有待核准的任務時顯示數量）、Queued、Running、Done。Done 包含 Completed、Failed 和 Cancelled。
- 租約顯示 agent 的 slug；agent 清單裡找不到時顯示 id。

## 狀態

| 狀態 | 畫面 |
|---|---|
| 第一次載入、按 Refresh | 骨架列 |
| 沒有符合篩選的任務 | `No tasks match the selected filter.` |
| 載入失敗 | `Could not load tasks.` 和 Retry，上方另有錯誤橫幅。已載入的任務保留 |
| 操作送出中 | 該任務的 Approve、Reject、Cancel Task 停用；其他任務不受影響 |

## 操作

- **Approve、Reject**：可附 decision comment。成功後立即更新任務，再重新載入清單。
- **Cancel Task**：尚未結束的任務都可以取消，不需要確認。
- **附件**：以帶 `Authorization` 的請求下載並存成檔案。
- **Refresh**：重新載入清單。平時清單由 Firestore 訂閱自動更新。
- 以上操作都能只用鍵盤完成。成功後如果焦點原本在被按的按鈕上，會移到該任務的標題。

## 錯誤處理

- 操作失敗時任務維持原狀，comment 保留，可以再按一次。錯誤訊息包含任務標題和 id。
- 回應是 404 或 409 時，表示任務已被別處改變，清單會重新載入。
- 標題、說明、摘要和 payload 都當作純文字顯示。

## 重要決定

- **較舊的清單回應會丟棄。** 每次載入都有序號。操作成功後，之前發出的載入也視為過期，避免剛核准的任務又變回待核准。較新的請求還在路上時，較舊的回應仍會採用，否則頻繁更新會讓畫面一直沒有資料。
- **登出時丟棄尚未回來的回應**，避免上一位使用者的任務出現在畫面上。
- **停用的按鈕用 `aria-disabled`**，不用 `disabled`，鍵盤焦點才不會消失。重複按下由程式擋掉。
- **待核准的卡片只在這些任務改變時重畫**，別的任務更新進度時不會打斷正在輸入的 comment。重畫時保留游標位置。
- **成功和失敗訊息帶任務標題和 id**，因為同時可能有多個標題相近的待核准任務。
- **不使用 #23 新協定的狀態和欄位**，該協定尚未核准。

## 和定案設計的差異

以下等使用者確認。

| 差異 | 原因 |
|---|---|
| 附件顯示 `Artifact <id>`，沒有檔名、大小和檔案圖示 | 任務只有 `artifact_ids`，需要 API 提供中繼資料 |
| decision comment 未聚焦且沒有內容時，標籤在框內，看不到 placeholder | weave-surface text field 的預設行為 |
| 成功和失敗訊息後面加任務標題和 id | 分得出是哪一個任務 |
| 任務 id 是完整 UUID | 設計的短 id 是範例資料 |
| payload 的 key 依字母排序 | JSON 解析後的順序 |
| 格狀區依 API 順序排列，和設計範例的順序不同 | 不另外排序 |
