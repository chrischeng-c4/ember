# 沒有權限時的畫面

登入成功、但帳號不在伺服器的允許名單時顯示。
屬於 epic #3，本畫面是 #14。設計是 Claude Design「Ember Design」的 Desktop-NoAccess、Phone-NoAccess 和 NoAccess-States。

## 現況

- 登入後，介面同時送出 threads、tasks、agents、memories 四個請求，並啟動 Firestore 訂閱。
- 名單外的帳號四個請求都回 403，使用者看到的是空的工作區和錯誤橫幅。
- 403 的錯誤碼是 `FORBIDDEN`，和「這筆資料不是你的」相同；儲存層的權限錯誤也會變成 `FORBIDDEN`。只看狀態碼或現在的錯誤碼，分不出是不是名單外。
- 訂閱啟動後沒有留下取消用的 handle；訂閱的權限錯誤只寫到 console。

## API

- 名單外的帳號回 403，錯誤碼改為 `NOT_ALLOWLISTED`。其他 403 維持 `FORBIDDEN`。
- 新增 `GET /api/v1/me`（只給人類使用者）。通過回 200 和自己的 `uid`、`email`。它不讀任何工作區資料。
- 介面只用 `NOT_ALLOWLISTED` 判斷沒有權限，不比對訊息文字。

## 何時顯示

| 情況 | 畫面 |
|---|---|
| 任何 API 回應是 403 `NOT_ALLOWLISTED` | 沒有權限 |
| 403 `FORBIDDEN` | 不切換畫面，照現在的方式顯示該操作的錯誤 |
| 401（登入過期、token 無效、貼上的是 agent key 或已撤銷的 key） | 檢查時顯示「無法確認權限」，提示重新登入 |
| 斷線、500、503、回應無法解讀 | 檢查時顯示「無法確認權限」，可重試。已在工作區時照現在的方式顯示錯誤 |
| 讀不到 `/api/v1/config` | 照現在的方式顯示設定警告 |

斷線和伺服器錯誤永遠不顯示成「沒有權限」。

## 檢查權限

- 登入或還原登入狀態後，先呼叫 `GET /api/v1/me`。通過後才載入資料、啟動訂閱、顯示工作區。
- 檢查期間顯示 `Checking access…` 和進度指示。不顯示導覽、分頁、空清單、Enable Push 或帳號選單。
- 檢查失敗時顯示 `Could not check your access`、原因、Retry 和 Sign out。
- 帳號換掉或登出後才回來的檢查結果一律丟棄。
- 同一帳號已通過檢查後再次回報登入時，不再顯示檢查畫面。
- 網址上的 `?thread=`、`?task=` 在檢查期間保留，通過後照常開啟。

## 沒有權限畫面

- 頁首只有名稱和模式標籤。
- 標題 `No access`，說明 `This account is not on the allowlist for this workspace.`
- 目前帳號（email，沒有時用顯示名稱）。用手動 token 登入時顯示 `Signed in with a pasted token`。
- 自己的 UID，完整顯示，可換行，點一下全選。一般登入取 Firebase 使用者的 UID；手動 token 取 token 的 `sub`，取不到就不顯示 UID 區塊。
- **Copy UID**：成功顯示 `UID copied.`；失敗顯示 `Could not copy. Select the UID and copy it yourself.`
- `Ask the administrator to add your UID, then check again.`
- **Check again**：重新呼叫 `GET /api/v1/me`。送出中按鈕停用（`aria-disabled`）並顯示 `Checking…`。仍是名單外時顯示 `Still no access. The administrator may not have applied the change yet.`；通過就進工作區；其他錯誤在按鈕下方顯示 `Could not check your access.`，畫面不變。
- **Sign out**：回到登入畫面。Google 登入要讓使用者選帳號（`prompt=select_account`），否則可能直接用回同一個帳號。

不顯示名單內容、管理者是誰、其他帳號或任何工作區資料。

## 使用中途被移出名單

- 下一個回 `NOT_ALLOWLISTED` 的請求讓畫面切到沒有權限。
- Firestore 訂閱回 `permission-denied` 時，重新載入該清單，讓 API 回答。
- 任何請求回 `NOT_ALLOWLISTED` 後，先用 `GET /api/v1/me` 確認目前帳號，確認了才切換，舊帳號的晚到回應不會影響新帳號。API 通過時留在工作區，資料仍可用 Refresh 更新。
- 切換時：取消全部 Firestore 訂閱；清掉 threads、訊息、tasks、agents、memories、草稿、待上傳附件、剛發出的 agent key 和橫幅；關閉對話框；中止上傳；之後回來的舊回應丟棄。帳號本身保留，才能顯示 UID。

API 的允許名單和 Firestore rules 的名單是兩份。管理者新增使用者時兩邊都要加，否則沒有即時更新。

## 鍵盤和螢幕閱讀器

- 出現時焦點移到標題 `No access`（`h1`，`tabindex="-1"`）。「無法確認權限」同樣處理。
- Tab 順序：Copy UID、Check again、Sign out。
- 複製和重試的結果放在一直存在的 `role="status"` 區域，內容改變時會被念出。
- 檢查中的進度指示有名稱 `Checking access`。
- 通過檢查後，焦點移到目前分頁的標題。

## 重要決定

- **先檢查，再載入。** 四個載入請求的回應順序不固定；先檢查就不會閃出空的工作區，也不會出現四個錯誤橫幅。代價是登入多一個請求。
- **專用的錯誤碼。** 狀態碼和訊息文字都不可靠。`NOT_ALLOWLISTED` 只由身分驗證產生。
- **專用的 `/api/v1/me`。** 用資料清單來檢查的話，儲存層的錯誤會和權限混在一起。
- **由使用者按 Check again，不自動輪詢。** 名單要等管理者修改並套用，時間無法預期。
