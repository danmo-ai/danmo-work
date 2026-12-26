# Danmo 持久化执行内核设计与审计

状态为提案。基线为 danmo-agent `15eda92`、danmo-work `141f317d`、Pi `99807607b6` 的 packages/durable。工作区按三个仓库同级、Pi 位于 ai-agent/pi 的布局引用源码。目标是直接换代，不提供旧数据库、API 或执行语义的兼容层。本文及复现补丁不修改线上行为。

## 1. 决策摘要

将 **一次可提交的状态转换** 作为执行单位。SQLite 保存每个任务下一步要做什么、已确认的输入与结果、正在等什么。进程只持有可丢弃的执行权和缓存。重启时读取任务阶段继续，禁止通过扫描自然语言对话推断外部操作是否已经发生。

| 问题 | 决策 | 可验证的结果 |
|---|---|---|
| 谁拥有执行状态 | danmo-agent 独占一个执行库，Work 通过命令和订阅读写 | 删除 Work 投影后，运行、队列、审批和结果均可重建 |
| 如何继续 | 同一任务从持久化阶段继续。重试终态任务创建新 Run | 已发出的终态永不撤回 |
| 如何防重复 | 命令去重、任务代次、稳定操作 ID、外部幂等或查证 | 旧执行者无法提交，未知副作用不会被自动再发 |
| 长时间等待 | 持久化等待条件、信号、定时器 | 等待时没有执行租约、线程或并发槽依赖 |
| 模型看到什么 | 固定请求清单，按不可变消息块构建，摘要是派生数据 | 可解释每次请求保留、替代和省略了哪些内容 |

**边界**：单机多进程、本地 SQLite、远端客户端经 Work API 访问。每个会话分支最多一个非终态根 Run，子任务并行。执行库提供本地事务一致性。对任意 Shell、第三方 API、模型请求无法保证外部恰好执行一次。遇到不确定结果必须展示、查证或交由用户决定。

## 2. 审计证据

### 2.1 已运行的反例

[复现补丁](durable-runtime-repro.patch) 只插入三个断言。隔离副本中两个 crate 原有库测试 49 + 33 通过。新增断言在基线全部失败。测试的是组件契约，未模拟真实机器断电或真实双进程调用。

| 编号 | 构造与实测 | 原因与影响 |
|---|---|---|
| E1 高 | A 取得长期有效租约，B 再调 claim 也成功 | [claim_run](../../danmo-agent/crates/agent-store/src/lib.rs#L233) 只按 ID 更新。[renew](../../danmo-agent/crates/agent/src/lib.rs#L1094) 忽略 Ok(false)。扫描与领取之间存在竞争，失权后写入也缺少代次校验 |
| E2 高 | 首次 x 被拒，有 result 无 settled。第二次 x 的输出 second 已 settled，恢复却得到 expired | [uncommitted_settled_results](../../danmo-agent/crates/agent/src/recovery.rs#L93) 按同名已提交数量跳过 settled，错误假设两者一一对应。并行同 ID 即使数量相同也不能靠完成顺序配对 |
| E3 中 | system、旧问答、当前目标、4000 字节工具结果、结尾，keep=0、预算 512，实得 4026 字节 | [snip_head](../../danmo-agent/crates/agent-runtime/src/runner.rs#L2264) 第一轮移除旧问答后仍沿用旧 last_user，第二轮从应删工具块之后开始。这一用例有充足空间保留必要内容 |

在 danmo-work 根目录运行，要求同级 danmo-agent 有该版本与所需 Rust 依赖。最后一条测试命令在基线上应返回失败。

```sh
review_dir=$(mktemp -d)
git -C ../danmo-agent archive 15eda92 | tar -x -C "$review_dir"
(cd "$review_dir" && git apply -) < docs/durable-runtime-repro.patch
(
  cd "$review_dir" || exit 1
  cargo test --locked -p danmo-agent -p agent-runtime --lib -- --skip audit_
  cargo test --locked -p danmo-agent -p agent-runtime --lib --no-fail-fast audit_
)
```

### 2.2 从代码可确认的缺口

以下依据读写顺序和数据形状，尚未做端到端故障注入。高优先级表示可影响用户数据、授权、外部执行或任务活性。

| 编号 | 证据和最小故障序列 | 目标约束 |
|---|---|---|
| E4 高 | [常规结束](../../danmo-agent/crates/agent-runtime/src/runner.rs#L813) 先发 report、turn.ended，[finish_execution](../../danmo-agent/crates/agent/src/lib.rs#L1129) 后调 finish。中间退出会出现已结束事件却无结果。只有部分路径使用 finish_with_event | 答案采纳、终态、结果、事件、释放根槽同一事务 |
| E5 高 | [cancel](../../danmo-agent/crates/agent/src/lib.rs#L608) 对执行中任务先 set_status(cancelled)，结果后写。此时退出，[running](../../danmo-agent/crates/agent-store/src/lib.rs#L351) 不再扫描它 | 取消意图是可恢复的非终态，终态必须有结果 |
| E6 高 | [claim_steering](../server-rust/src/pending.rs#L173) 删除并提交后，[apply_soft_steers](../../danmo-agent/crates/agent-runtime/src/runner.rs#L827) 才写另一库。中途退出可丢整批或后半批。[产品创建 Turn](../server-rust/src/product.rs#L1810) 也晚于 Agent 启动 | 消息入箱、消费、任务创建和历史追加归一个事务域 |
| E7 高 | [审批](../server-rust/src/approvals.rs#L137) 先读 pending，再写内存 scope、[无条件更新](../server-rust/src/product.rs#L1010)、通知、跨库记决定。两个客户端均可先读到 pending，后写覆盖前写，执行者可能已经读到前一决定 | 唯一决定、作用域、授权凭据、唤醒、审计同一提交 |
| E8 高 | [启动](../server-rust/src/main.rs#L245) 一次性扫描跳过旧进程未过期租约，未见该路径安排到期复扫。[恢复](../../danmo-agent/crates/agent/src/lib.rs#L732) 还先修日志再领取执行权 | 无通知也能在到期后接管，领取成功前禁止修复 |
| E9 高 | [reopen_run](../../danmo-agent/crates/agent-store/src/lib.rs#L399) 清空终态结果并复用 ID，旧事件仍在。[历史重建](../../danmo-agent/crates/agent/src/lib.rs#L1188) 遍历会话全部主 Run，缺少目标上界。重试旧任务可能读入后来消息或越过旧目标的新摘要 | 终态不可逆，重试固定父节点和历史上界 |
| E10 中 | [插话](../../danmo-agent/crates/agent-runtime/src/runner.rs#L835) 入日志仅 content，带附件的 user.message 又被 [StoreEventSink](../../danmo-agent/crates/agent/src/lib.rs#L1372) 忽略。[工具结果](../../danmo-agent/crates/agent-runtime/src/runner.rs#L1428) 内存可含图片，settled 和 [重建](../../danmo-agent/crates/agent/src/history.rs#L88) 只存取文本 | 同一份多模态内容引用驱动实时请求和恢复 |
| E11 高 | [settle 失败](../../danmo-agent/crates/agent-runtime/src/runner.rs#L1243) 只告警，进程若在批量提交前退出，真实输出无法恢复。[读取摘要失败](../../danmo-agent/crates/agent/src/lib.rs#L910) 当作不存在 | 必要状态读写失败停止推进，区分缺失、损坏和暂时不可用 |

### 2.3 设计取舍与不优雅之处

- **工作流散落在三个层次。** Runtime 管工具与裁剪，EmbeddedAgent 猜测恢复动作，Work 的事件订阅结束后再执行压缩和队列调度。UI 投影器变成执行依赖，订阅失败可能打断后续工作。将所有影响执行的动作纳入任务图。
- **一套 ID 承担过多含义。** 外部 turn、内部 run、provider call、工具实例和尝试次数需要独立身份。不要让协议中的 call_id 做数据库身份。
- **等待被当作活跃计算。** 当前等待审批依赖 Future，启动过期是保守策略，适合短任务。跨设备长期等待需要持久化，并在恢复时检查有效期和权限。
- **取消范围过大，恢复粒度过粗。** 当前按 session 取消，孤儿子 Agent 默认失败。按拥有关系取消子树，独立后台工作必须显式脱离。
- **上下文有两套切点。** Runtime 按变动数组和字节删除，Work 按 Turn ID 和消息偏移摘要。工具名加参数相同也不代表内容相同。摘要在结束后阻塞队列，单个长 Run 可能先失去前期结论。
- **回放开销随整个库增长。** [session_runs](../../danmo-agent/crates/agent-store/src/lib.rs#L366) 先读全库 Run，随后逐 Run 加载历史。改为按分支、区间和索引读取，正常推进不得回扫全部事件。

## 3. Pi Durable 值得采用的部分

| Pi 源码或规格 | Danmo 采用方式 |
|---|---|
| [任务阶段](../../ai-agent/pi/packages/durable/src/harness/generation.ts#L76)、[意图和结果](../../ai-agent/pi/packages/durable/docs/spec.md#L2435) | 将 prepare/request/poll/retry/tools/finish 拆成类型化状态，保存外部句柄、下一次尝试时间和剩余预算 |
| [工具恢复](../../ai-agent/pi/packages/durable/src/harness/tool.ts#L275) | 默认禁止重发，已保存策略与当前实现均允许才重放。增加按操作 ID 查询真实状态的能力 |
| [Gate](../../ai-agent/pi/packages/durable/src/harness/tool.ts#L344)、[信号](../../ai-agent/pi/packages/durable/docs/spec.md#L2961) | 保存等待条件、决策与期限，处理信号早到、重复、迟到。审批和工具执行后的等待使用不同阶段 |
| [结构化并发](../../ai-agent/pi/packages/durable/docs/spec.md#L2744)、[Inbox](../../ai-agent/pi/packages/durable/docs/spec.md#L3103) | 父子关系及输入收据入库，区分当前轮插话和下一轮输入，父任务按结果唤醒 |
| [压缩](../../ai-agent/pi/packages/durable/src/harness/generation.ts#L544)、[切点](../../ai-agent/pi/packages/durable/src/harness/compaction.ts#L303) | 提前后台生成，硬阈值等待，同分支安全边界采纳，过期候选丢弃 |
| [可延迟提交的进度](../../ai-agent/pi/packages/durable/docs/spec.md#L2019)、[观察机制](../../ai-agent/pi/packages/durable/docs/spec.md#L6496) | 区分临时流输出与正式事实，断线重连以快照和游标恢复 |
| [任务定义](../../ai-agent/pi/packages/durable/docs/spec.md#L2105)、[任务终态](../../ai-agent/pi/packages/durable/docs/spec.md#L2453) | 固定处理器版本，缺失时阻塞并报告，按阶段连续崩溃次数熔断，保留结果收据 |

不引入 Pi 的通用文档引擎、任意脚本重演或多个存储后端。Danmo 的持久化边界可以由 Rust 枚举、SQLite 和不可变内容对象表达。继续保留按完成顺序保存工具结果、按模型顺序投递、重复调用检测、结构化 TODO 和文件变更。手动暂停、租约代次和外部查证是本方案的独立设计。

## 4. 目标内核与事务

```text
Native / iOS / Channels / Automation
             ↓ command_id                  ↑ snapshot + SSE cursor
Work API → Agent command handler → SQLite execution store → Work read models
                        ↑                 ↓
                  commit outcome     ready / expired / due
                        ↑                 ↓
                Model / Tool ← fenced task scheduler
```

Work 持有用户界面、身份、配置、知识库与可重建的产品视图。Agent 持有输入、执行和审批真相。所有影响执行的状态与事件写入同一个 SQLite 文件，启用外键、WAL、FULL 同步。大对象先持久化到项目隔离的不可变对象库，校验后提交引用，延迟清理无人引用的对象。日志不存明文凭据，持久化配置引用和版本，恢复时重新授权。

### 4.1 表与唯一性

| 关系 | 关键列和约束 |
|---|---|
| commands / submissions | 租户内 command_id 唯一，保存请求摘要和响应。同键异参冲突。输入含 branch_id、顺序、mode、附件引用、target_run、处理收据 |
| branches / runs | 分支固定父节点、head、active_run。Run 含 origin_submission、retry_of、状态、控制请求、revision、结果。非终态根 Run 按 branch 部分唯一，终态与 result 同时存在 |
| tasks | task_id、run_id、owner_task、kind、schema_version、phase、state、checkpoint、revision、epoch、worker、lease_until、due_at、restart_count。索引 state+due_at 和 state+lease_until |
| operations / receipts | 内部 op_id 唯一，(generation_id, round, ordinal) 唯一。保存 provider_call_id、最终参数、实现版本、授权、重放策略、外部句柄和结果引用。attempt 不改变 op_id |
| waits / signals / grants | wait_id、task_id、generation、条件、deadline、decision、scope、actor、policy_version。signal_id 去重，一个等待代次最多一个胜出决定 |
| entries / blocks | 不可变 entry_id，分支内递增 seq，消息 parts 引用，工具块保存有序 op_id。模型只消费闭合块。用户输入有唯一 submission_id |
| requests / summaries | 请求引用模型、系统指令、工具版本、条目区间、裁剪计划、摘要 ID、预估和实测用量。摘要记录 parent、branch、覆盖终点、来源版本、TODO 和文件变更游标 |
| events / consumers | 全局递增 cursor、唯一 event_id、聚合 ID 与版本、payload 引用、可见性。每个消费者记录已应用游标。一个 Run 只允许一条正式终态事件 |

任务表决定如何执行，entries 决定对话内容，events 负责审计和投影。三者由**同一个状态转换函数**写入，禁止上层直接拼事件改变状态。事件仅引用已提交事实，避免维护两套可编辑的消息。checkpoint 使用阶段专属枚举，不能用任意可空字段组合表示非法状态。

### 4.2 原子边界

每次转换在短事务内读取预期状态、验证条件、写入事实和事件。外部 I/O 永远在事务外。提交后才通知调度器和客户端，通知丢失由查询补齐。

| 事务 | 同时提交的内容 |
|---|---|
| 接收 | 去重收据、完整输入、队列位置。空闲且可调度时直接创建 Run |
| 消费 | 领取输入、追加一次 user entry、设置目标 Run 与请求边界、推进收据。禁止先删除队列 |
| 请求 | 冻结请求清单、消耗一次尝试预算、写 request intent。返回后一次提交响应、用量、全部工具子任务或最终答案候选 |
| 审批 | 最终参数绑定、等待记录与可见事件一起创建。决定、授权范围、唤醒和审计一起提交 |
| 工具 | 准备与审批之后写 intent。每个工具独立提交完整结果与 receipt。最后一个结果使父任务就绪。父任务一次按 ordinal 关闭整个工具块 |
| 收尾 | 校验控制状态与子任务，采纳答案、写终态结果和唯一事件、结算输入、释放根槽、标记下一输入可调度。无后置工作时与最终响应合并 |
| 摘要 | 先存候选。安全边界校验分支、父摘要和覆盖范围，原子移动摘要指针 |
| 投影 | Work 在自身事务中更新读模型并推进 consumer cursor。失败停在原游标重试，重放不触发工具、压缩或队列消费 |

### 4.3 调度与失权

```sql
UPDATE tasks
SET state='running', worker=:worker, epoch=epoch+1,
    lease_until=:deadline, revision=revision+1
WHERE task_id=:id AND revision=:observed
  AND ((state='ready' AND due_at<=:now)
    OR (state='running' AND lease_until<=:now))
  AND EXISTS (SELECT 1 FROM runs r WHERE r.run_id=tasks.run_id
              AND r.status='running' AND r.control='none')
RETURNING epoch, revision, phase, checkpoint;
```

这是常规工作领取条件。控制请求和清理使用独立的控制任务与条件。SQLite 写事务内统一取时。每次续租、写 intent、结算和阶段转换都检查 worker、epoch、revision、租约未过期与父级控制状态。更新零行则撤销整个事务，停止派发并取消本地执行。无法确认提交时，用稳定命令或操作 ID 查询收据后再决定。失权者的外部返回只可送交独立核对流程，不能直接修改结果。

调度器启动扫描、提交后唤醒、定时唤醒到最近 deadline 或 lease_until，并做有界周期复扫。任务睡眠归还租约，不消耗崩溃次数。模型失败、进程异常、正常暂停、用户重试分开计数。对同一阶段无进展的连续崩溃设置上限，真实进展才清零；另有 Run 总步数、费用、调用及时间预算。达到上限生成可解释的失败收据。处理器缺失进入 blocked，不能猜测新实现可安全重放。

### 4.4 执行状态和命令

```text
Run     queued → running → pausing → paused → running
        任一可取消状态 → cancelling → cancelled
        running → completed | failed

Task    ready → running → ready | waiting | sleeping | blocked | terminal
Generation  prepare → request → poll / retry_at / tools / finalize
Tool        prepare → gate → intent → execute / parked → receipt
```

Run 的等待原因由任务图派生。一个工具等审批时，其他独立任务仍能运行。若整个图只剩外部等待，UI 显示等待对象。暂停是持久控制状态，可覆盖等待，不抹掉等待原因。

| 命令 | 语义 |
|---|---|
| submit / steer / follow_up | 保存输入收据。steer 在下一请求冻结前按序消费，已封闭的 Run 显式转下一轮并返回去向。follow_up 仅在根槽空闲后消费。失败后默认保留队列等待确认 |
| pause | 写 pausing，禁止新 intent，允许已发出的操作在原代次提交收据。递归暂停拥有的子任务。所有在途操作到达安全点或显式进入待核对后才回报 paused |
| resume | 只解除 paused，保留原 Run、等待、预算、操作 ID。期间收到的信号可落库，恢复后再执行。仍在等待的任务不得提前运行 |
| cancel | 写 cancelling，取消未发出的动作和未决等待，递归处理所拥有子树。外部操作有界清理后，保留未知结果清单并提交 cancelled。取消不承诺回滚外部效果 |
| retry | 仅从终态创建新 Run 和新分支，引用原请求节点及已验证结果，显式选择是否纳入后来内容。未知写操作先核对，禁止盲重放 |
| recover | 调度器内部操作，按任务阶段和租约恢复，不改变用户控制意图、不生成第二份输入 |

所有命令返回 command_id、目标 ID、当前版本、持久化收据。审批、暂停、恢复等变更携带 expected_revision。相同命令幂等返回，不同命令与既有决定冲突返回当前事实和冲突状态。取消与完成按事务提交先后裁决，已进入 cancelling 后禁止提交成功。暂停期允许接收外部结果，deadline 依绝对时间继续计时。

### 4.5 外部动作与审批

1. 先完成工具解析、参数规范化、路径和权限解析、Hook 改写。冻结工具实现版本、最终参数、目标资源、主体、工作区及策略版本。批准只对这一份操作有效，后续改写使批准失效。
2. 建立 wait 时同时检查已到达的合法信号。审批只接受已签发的 wait_id 与对应代次。先验证身份和权限，再按 pending、版本和期限做条件更新。超时、拒绝、取消和批准只能有一个胜者。相同决定可重读，冲突决定必须显式返回。会话授权可撤销、有范围和有效期。
3. 写 intent 前重新检查权限、资源前置条件和控制状态。审批通过后若资源已变化，重新准备和审批。独立工具可并行，冲突写按资源串行；无法判定影响范围的 Shell 默认独占工作区写通道。未知写结果保留冲突屏障。
4. 区分等待审批、工具主动 park、外部已投递三种状态。主动 park 保存继续所需 checkpoint 和外部句柄，醒来调用恢复入口。外部任务有句柄先查询。无句柄且可能执行过的副作用进入 needs_reconciliation，模型不得换一个调用 ID 绕过同一目标的屏障。

| 中断时事实 | 恢复动作 |
|---|---|
| 还未写 intent | 继续准备或等待，不伪造过期结果 |
| 已写 intent，纯读且现策略也允许重放 | 以同一 op_id 新建 attempt，记录读取时点，必要时验证文件版本 |
| 外部系统支持幂等键或查询 | 先查，按协议以同一键恢复。键已过期或证据不足转人工核对 |
| 未知 Shell、写文件、发消息等 | 不自动重发。展示目标、已知证据及可能影响，允许确认已生效、确认未生效后重试或终止 |
| 已有完整 receipt | 直接按序汇入工具块，不调用工具 |
| 模型流中断 | 草稿标中断，不加入正式模型历史。可轮询则沿用句柄，否则计入尝试和潜在费用，有限退避 |
| 最终答案已提交，客户端未收到 | 按游标重放终态，禁止再次请求模型 |

父任务与子任务使用稳定的创建键。子任务结束在同一事务保存结果并检查父等待条件，父重入只取得已有收据。支持全部完成、任一完成和限时等待，记录胜者及其余子任务的取消策略。禁止拥有关系成环。独立后台任务单独建根并明示生命周期。

## 5. 一个上下文管线覆盖长 Run 和跨 Run

保留两个不同概念。执行 checkpoint 指向下一动作，摘要 checkpoint 描述已覆盖的事实。摘要不得决定任务完成、审批通过或工具是否已执行。

### 5.1 请求清单

1. 读取分支固定前缀、已采纳摘要和尾部闭合块。一个工具块包含 assistant 调用及全部按序结果，切点只能在块间。单个长 Run 可以切开，用户目标、约束和未决项保留独立引用。
2. 每次请求冻结模型能力、系统指令与动态工具版本、摘要版本、条目 ID、媒体对象、裁剪理由、估算及输出预留。完整内容需可按权限从对象库取回。恢复时沿用清单，必要权限已撤销则阻塞并重新规划。记录正式输入，不依赖再次执行动态 Hook。
3. 以模型 Token 预算计算。令 W 为窗口，R 为输出预留，M 为估算误差余量，硬输入上限 H = W − R − M。输入 I 计入系统、schema、摘要、文本、媒体和协议开销。使用可用的模型计数器，以上次实测残差校准同一模型和提示版本，窗口或模型变化后重新估算。
4. 按优先级保留强制指令、当前目标、用户纠正、必要的决策、最近闭合块。工具结果只在明确允许且内容相同或可证明被覆盖时去重。长输出使用结构化提取、首尾和可取回引用。用稳定 block_id 选择集合后一次生成投影，禁止边删边用旧下标。裁剪不改原始日志。
5. 必需内容本身超限时返回 context_unsatisfiable，列出占用最大的类别和可行处理方式。禁止删除核心约束、拆工具对或无限重复请求。

### 5.2 后台与阻塞压缩

每次 prepare 和 Run 收尾都调用同一规划器。初始建议在 I 超过 0.75H 时安排后台任务，在 I 超过 H 时禁止直接发送。这是待压测参数，按模型、摘要耗时和最近每轮增长量调节提前量。例子取 W=128000、R=8192、M=4096，H=115712，后台起点 86784。切点按可保留的实际 Token 和完整块求取，预留摘要自身空间。

- 后台任务固定 branch、base_summary、covered_through、源区间版本、策略和模型。每个相同来源只允许一个活动任务。固定前缀可同时追加尾部，不因 head 增长而废弃有效候选。
- 生成增量摘要并保留来源条目引用。用户目标、TODO、文件变更、授权等结构化事实走单独投影，不能靠摘要恢复授权。按块分段生成超长前缀摘要，记录费用、用量和失败原因。
- 仅在请求边界采纳。检查父摘要未变、覆盖单调前进、前缀仍属于该分支且未被撤销、切点完整。若其他候选已推进基线，当前候选作废，按新基线重新规划。旧清单仍可解释。
- 后台失败不阻断仍能装下的请求。超过硬限优先等待已有任务，再做一次确定性紧急裁剪。服务端 overflow 记录实际误差，仅允许在输入严格减小后额外重试一次。无进展时返回明确失败，保留输入和最近有效摘要。

## 6. 可观察性、交付与验收

### 6.1 客户端契约

- UI 取同一读事务下的快照和 cursor，再订阅更大游标。事件至少一次投递，按 event_id 去重。超出保留期重新取快照。读取历史不会执行动作。
- 正式消息、决定、结果和状态仅在提交后可见。草稿按 request_id 和片段序号合并，允许约一秒丢失窗口并显式标为临时。恢复后遗留草稿不能触发工具。
- 界面分别显示等待审批、已暂停、正在停止、外部效果待核对、处理器缺失、压缩中。展示动作作用范围与不可撤销影响。应用关闭默认为交还执行权，用户停止必须显式发 cancel。
- 指标包括可领取任务最老等待时间、过期租约接管延迟、失权写拒绝、未核对操作数、审批冲突、投影落后、压缩前后 Token、摘要费用和阻塞耗时。按 run/task/op 串联，不把敏感参数写入普通日志。

### 6.2 代码归属与替换顺序

| 目标模块 | 职责与删除项 | 完成门槛 |
|---|---|---|
| agent-core / agent-store | 类型化命令、状态转换、SQLite 唯一约束、收据、事件。移除分离的 set_status、finish、reopen_run 和任意写执行事件接口 | 任意提交点崩溃后状态合法，旧代次写入全部拒绝 |
| agent-runtime / agent | 调度、模型阶段、工具任务、父子任务、控制命令。移除靠修补对话推进执行、无条件过期和启动时一次接管 | 重启、暂停、取消、超时、重复回调矩阵通过 |
| agent-context | 单一请求规划器、对象引用、摘要任务、成本统计。移除 product.rs 的历史遍历和 runner 的就地删除 | 所有上下文属性测试通过，长任务和跨轮采用相同切点规则 |
| Work server | 命令网关、身份校验、读模型、快照和订阅。移除双库执行写、内存 approval_scope、订阅结束驱动调度 | 清空投影重建不影响执行，断网命令重发不重复 |
| Native、iOS、Channels、Automation | 统一命令与收据，更新审批、队列和状态展示 | 多端同时决定只生效一次，客户端关闭不丢已接收输入 |

按依赖顺序开发，使用全新执行库和命令协议一次切换。没有双写、兼容适配或旧 Run 猜测式导入。旧库保留只读归档且不自动执行其中的任务。部署前先停止旧调度器并核对未完成的外部动作，避免两个系统同时发出副作用。

### 6.3 必须通过的测试

使用可控时钟、两个独立进程、实际 SQLite 文件、记录调用次数的假模型和假工具。每个事务前后、发出外部请求前后、收到响应到落盘之间都注入强制退出。恢复后对比事实、调用次数和输入清单，不能只断言最终文案。

| 场景 | 必须满足 |
|---|---|
| E1、E8 双进程竞争、旧进程复活、到期前重启 | 同一代只有一位胜者，过期后无需再次重启即可接管，失权者不能写回 |
| E2、E11 同批同 ID、跨轮复用、拒绝后复用、逆序完成、settle 写失败 | 每个 op_id 唯一匹配；已有收据不丢；持久化失败后不得推进新副作用 |
| E4、E5 取消与最后响应并发、终态前后退出 | 恰好一条终态和一个结果，已采纳最终答案不再次生成 |
| E6、E10 插话批次中退出、图片工具、重发命令 | 每条输入有且仅有一个去向，恢复后正式请求内容引用一致 |
| E7 批准、拒绝、超时、撤销、改参、重复信号 | 仅一个决定生效，失效批准无法触发工具，暂停中不执行 |
| E9 重试较早 Run，之后已有新消息与新摘要 | 新分支不含未来消息，原结果和分支保持不变 |
| 外部操作已生效但无收据，子任务完成时父进程退出 | 未知写零次自动重发，已完成子任务零次重复启动 |
| E3 旧历史删除、随机工具块、多模态、超大单块 | 保持协议配对和用户目标，预算可满足则不超限，否则明确失败 |
| 后台摘要乱序返回、摘要生成时分支变化、服务端 overflow | 覆盖范围不回退、不跨分支，重试有界，下一输入不等待非必要摘要 |
| 投影失败、丢通知、磁盘写满、提交结果未知 | 可按收据查证和重建，不能因 UI 失败重复调用外部系统 |

发布条件为上述不变量全部通过、故障注入无遗漏输入和重复终态、无未授权调用、无未知副作用自动重放。运行基准另行记录吞吐、恢复延迟、摘要开销和首 Token 延迟，不能把本次三个组件级反例视为整套系统验证。
