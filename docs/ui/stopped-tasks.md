# 停住的任務

任務停住、需要人處理時，Tasks 畫面怎麼顯示，以及人可以做什麼。
屬於 epic #23，issue #67。規格是 [connector protocol](../design/agent-connector-protocol.md) 第 5、7.11、17 節。
**狀態：repo 擁有者已於 2026-12-20 確認設計稿，尚未實作。** 現有畫面見 [tasks.md](tasks.md)。

設計在 Claude Design「Ember Design」：

| Board | 內容 |
|---|---|
| Desktop-Tasks-Stopped、Phone-Tasks-Stopped | Tasks 畫面，同時有多個停住的任務 |
| Phone-Task-Retry | 手機的重試畫面（全螢幕） |
| Stopped-States、Stopped-States-Phone | 1440 和 390 的所有狀態、對話框、訊息和通知 |

畫面副標題改成 `Follow what your agents are doing, and act when a task needs you.`，取代含 leases 的現有句子。

重試的權限、`retry-options` 和推播是 connector protocol 第 7.11 節的補充（核准後的補充，repo 擁有者已於 2026-12-20 確認）。

## 哪些任務算「停住」

| 條件 | 狀態標籤 |
|---|---|
| `needs_human` | `Stopped` |
| `running` 且 `lease_expires_at` 已過（重讀任務後仍是如此） | `No response` |

畫面不使用 lease、claim 這些詞。執行中的任務顯示 `<agent> is working on it`，取代現在的 `Leased by … until`。
`attempt` 顯示為 `Tried N times`。

## 排序和篩選

- 順序：待核准 → 停住（`Stopped · N`）→ 其他。
- 停住的任務由舊到新排列，新的出現在最下面。時間用 `needs_human` 的 `updated_at`，或 `lease_expires_at`。
- 新增篩選 `Stopped`，放在 `Needs Approval` 後面，有任務時顯示數量。390 寬度不用捲動就看得到。
- `No response` 只算在 `Stopped`，不算在 `Running`。
- 導覽列 Tasks 的數字是待核准加停住（見「決定」）。
- 卡片換位置後的 0.8 秒保護（tasks.md）同樣適用。

## 卡片

- 原因和可以做什麼，用一般人看得懂的句子。
- `needs_human_note` 標示為 agent 寫的、未經檢查，當純文字顯示。超過 3 行截斷，`Show all` 展開。
- 有 `progress_message` 時顯示為 `Last saved progress`。
- 按鈕：`Cancel Task`（和現在一樣，不需確認）和 `Retry…`（開對話框）。

| `needs_human_reason` | 標題 | 說明 |
|---|---|---|
| `released` | The agent gave it back without a result | `<agent>` started the work, then stopped without reporting a result. Part of it may be done already. |
| `attempt_limit` | It was tried too many times | `<agent>` started this task N times and did not finish. Ember stopped it so that it does not keep repeating. |
| `resume_limit` | It restarted too many times | `<agent>` restarted this task again and again without finishing it. |
| `not_allowed` | No agent is allowed to take it | The rules no longer let its agent work on this task. Choose another agent, or cancel it. |
| `agent_gone` | Its agent was removed | `<agent>` was removed and cannot continue. Choose another agent, or cancel the task. |
| `agent_disabled` | Its agent was turned off | Agents created by hand are turned off in this hub. Choose a registered agent, or cancel the task. |
| 不認得的值 | It stopped | This page does not know why. Reload the page to see more. You can retry or cancel the task. |
| `No response` | `<agent>` stopped responding | Nothing heard since `<time>`. It may still be working, and it may come back and finish. |

## 停用重試

停用的按鈕用 `aria-disabled`，原因以文字顯示（不是 tooltip）。取消一直可用。

使用者能不能重試、能交給誰，要打開對話框才查（`retry-options`），所以**卡片上的 `Retry…` 不因權限停用**。沒有權限時，原因顯示在對話框裡。

| 情況 | 位置 | 文字 |
|---|---|---|
| 專案已封存，任務還沒被取消（封存未完成） | 卡片，`Retry…` 停用 | `<project>` is archived, so nothing can be retried. You can cancel the task. |
| 使用者不能用原本的 agent | 對話框，該選項停用 | Only its owner, `<owner>`, can give it work |
| 沒有任何可選的 agent | 對話框 | No agent can take this task |

已被封存取消的任務沿用現有文字 `Cancelled because the project was archived.`。

## 取消執行中的任務

取消不需確認。任務取消前是執行中（含 `No response`）時（`cancelled_while_running`）：

| 位置 | 文字 |
|---|---|
| 取消後的通知（會自動消失） | Task cancelled. It may keep running on that computer for a while. |
| 已取消的卡片（一直留著） | Cancelled while it was running. The work may have continued for a while on that computer. Anything already sent or deployed is not undone. |

排隊中、從未開始或已停住的任務取消後不顯示這段。提醒放在卡片上，因為通知會消失，而且其他人和重新載入後也要看得到。

## 重試對話框

打開時先查 `retry-options`。載入中顯示骨架和停用的 `Retry task`；失敗顯示 `Could not check who can retry this.` 和 `Try again`。
`can_retry` 為 false 時，依原因顯示下面「API 回應」的同一段文字。

對話框寫出任務標題和短 id，內容依序是：

1. 仍可能在執行（`No response`）時的警告：agent 可能還在工作；重試後同一件事可能做兩次，舊的那次之後回報的內容會被拒絕。使用者是那個 agent 的擁有者時：`Stop it on its machine first if you can.`；不是時：`Ask its owner, <owner>, to stop it first.`；手動建立的 agent：`Ask whoever runs it to stop it first.`。標題改為 `Retry while it may still run?`，按鈕是 `Wait` 和 `Retry anyway`。
2. 從哪裡開始（依目前選的 agent）：
   - 同一個 agent，或同一擁有者的 agent，且有進度：下一次執行會拿到進度，可以從那裡接著做，但不保證。
   - 不同擁有者的 agent（含手動建立的）：`It starts from the beginning. The saved progress is discarded.`
   - 沒有進度：從頭開始。
   - 次數和步數一律歸零。還沒選 agent 時：`What the next run starts with depends on the agent you choose.`

每個 agent 選項在選之前就寫明 `continues from the saved progress` 或 `starts from the beginning`。
- 選同一個 agent 且任務跑過時：`If it is still busy with earlier work, this task starts after that stops.` 伺服器無法確定舊的 session 是否停了，所以一律顯示。
- 選不同擁有者的 agent 且任務有討論串時（C4 起，agent 能讀討論串後才顯示）：`<agent> can still read this thread, including the earlier agent’s messages.`

3. 外部影響的提醒：寄送、發布、部署、付款這類步驟可能再做一次。從未開始的任務（伺服器回 `started: false`）改成說明不會重複任何事。
4. `Who should do it`：同一個專案的 agent。

| agent 選項 | 顯示 |
|---|---|
| 原本的 agent，可用 | 預設選取，`(same agent)` |
| 原本的 agent 目前不接受任務 | 可選，`Not accepting tasks now. The task will wait.` |
| 原本的 agent 不可用 | 停用並說明原因，不預選；`Retry task` 停用，`Choose an agent to retry.` |
| 使用者自己的 agent | `Yours` |
| 同一擁有者的其他 agent | 可選，`continues from the saved progress, not the files on the other machine` |
| 不同擁有者的 agent | 可選，`starts from the beginning. The saved progress is discarded` |
| `AGENT_NOT_ACCEPTING` | 停用，`Not accepting tasks` |
| `TRIGGER_NOT_ALLOWED` | 停用，`Only its owner, <owner>, can give it work` |
| `HAND_MADE_AGENTS_DISABLED` | 停用，`Turned off in this hub` |
| `AGENT_DORMANT` | 停用，`Inactive for a long time. It returns when it registers again` |
| `AGENT_REVOKED`（只有原本的 agent 會列出） | 停用，`Removed` |
| `unassigned_allowed` | 多一個 `Any available agent` |

沒有任何可選的 agent 時：`No agent can take this task`，列出不能選的原因，按鈕是 `Close`、`Cancel Task`、`Go to Agents`。

送出中：按鈕顯示 `Retrying…`，兩個按鈕停用，不能關閉（和 agents.md 的確認對話框相同）。

## API 回應

| 回應 | 行為 | 文字 |
|---|---|---|
| 成功 | 關閉，重新載入 | “`<title>`” (`<id>`) is queued again for `<agent>`. |
| `409 TASK_NOT_RETRYABLE` | 關閉，重新載入 | “`<title>`” was not retried. Somebody else acted on it first, or its agent came back. The card shows what happened. |
| `409 PROJECT_ARCHIVED` | 關閉，重新載入 | `<project>` was archived, so the task was not retried. |
| `404 NOT_FOUND` | 關閉，移除卡片 | This task does not exist any more. |
| `403 TRIGGER_NOT_ALLOWED`、`NOT_AGENT_OWNER`、`FORBIDDEN` | 關閉，重新載入 | You cannot retry this task. Only the owner of the agent can. |
| `409 AGENT_NOT_ACCEPTING` | 留在對話框，停用該 agent | `<agent>` no longer accepts tasks. Choose another agent. |
| `409 AGENT_NOT_IN_PROJECT` | 同上 | `<agent>` is not in this project. Choose another agent. |
| `409 AGENT_DORMANT` | 同上 | `<agent>` has been inactive too long. Choose another agent. |
| `409 HAND_MADE_AGENTS_DISABLED` | 同上 | `<agent>` is turned off in this hub. Choose another agent. |
| `409 AGENT_REVOKED` | 同上 | `<agent>` was removed. Choose another agent. |
| `503 BUSY`、`429`、`500` | 留在對話框，保留選擇 | Could not retry the task. The server is busy and nothing was changed. Try again. |
| 連不上或沒有回覆 | 留在對話框 | No answer from the server. The retry may or may not have happened. Trying again is safe: if the first one got through, nothing changes. |
| 取消得 `409` | 重新載入 | The task had already ended, so it was not cancelled. |
| 取消失敗 | 卡片不變 | Could not cancel the task. Try again. |

## 通知

| 事件 | 標題 | 內文 |
|---|---|---|
| 一個任務停住 | Task stopped: `<title>`（有多個進行中的專案時前面加專案名） | 原因的固定句子，接著 Open it to retry or cancel.（不含 agent 寫的說明） |
| agent 被撤銷 | `<agent>` was closed | N tasks need you.（每次撤銷一則） |

收件人和開啟方式和其他任務通知相同。`No response` 是瀏覽器依時間判斷的，C2 不會有通知。

## 決定

repo 擁有者於 2026-12-20 確認（connector protocol 第 20.3 節）：

| 問題 | 決定 |
|---|---|
| 原本的 agent 可能還在跑時，誰可以把任務交給別的 agent？ | 能把工作交給新 agent 的人就可以 |
| 取消不一定能立刻停下 session，connector 保證什麼？（第 7.4 節） | 立刻停自己的部分並通知 session；不保證 session 已停；停下前不接新任務；重新開機自動解除，或由人確認。畫面在卡片上說明 |

其他項目（取消不再確認、數字計入停住的任務、失去連線不推播、清除核准欄位、`retry-options`、推播文字、跨擁有者不帶進度）由 console 以預設定案，見同一節。
