# MathCat 外层 harness 操作与验收

适用于 Task 1—7 的兼容版本。以下模型链路使用 fake backend 验收，不代表已完成真实模型质量评测；自然语言独立审核不等于形式化证明。

## 运行和数据

在 `math-research-mvp` 目录执行 `cargo run --bin mathcat-v2 -- --bind 127.0.0.1:8900`。启动器按安装根定位运行目录，也支持 `--database`、`--data-root`、`--token-file` 指向该安装根下的隔离路径；不要让测试或另一实例打开正在运行的数据库。真实研究由显式授权的 Run 启动，启动 HTTP 服务本身不等于授权模型调用。

SQLite 的 `v2_projects.document` 是项目聚合状态；`v2_events` 记录同事务提交的事件游标。原始 artifacts 位于项目 `.mathcat/artifacts` 下，注册记录提供 ID、路径和 SHA256。查看时使用只读连接或受鉴权的项目 snapshot/events 接口，勿修改运行中的 JSON、事件历史和证据文件。

## 状态判读

| 位置 | 含义与处理 |
|---|---|
| usage.running / dispatch_started | 已分配调用，后一个字段表示跨过本地派发检查；不能据此推断外部执行完成 |
| usage.unknown | 外部交付或终止不确定；继续计入预算，禁止自动重新调用或释放未知槽位 |
| run.pausing + outstanding_cancellation | 仍有未确认取消。不能把它当作已暂停或已结束执行 |
| invocation_records.output_saved | 输出和输入材料已冻结；恢复先验证 SHA 和代际，再本地提交，不再次调用模型 |
| invocation_records.committed | 本地业务、动作回执、记忆与调用终态已原子提交；重复处理复用结果 |
| invocation_records.stale | 控制、任务、题面或路线代际过期；原始材料保留，禁止写进新任务 |
| effects_done / recovery_error | Fact Gate、文件导出等事务后步骤是否结束；本地错误会保留待处理记录并阻塞所属运行 |
| action_receipts.applied / rejected / deferred | 动作已应用、独立拒绝、或仍需读取材料；pending_approval 沿用人工分工批准流程 |
| dispatch_batches.pending / prepared / supplied | 普通输入合并中、输入已准备、宿主已确认供给。供给不代表采纳、理解或数学认证 |

## 排查 unknown

1. 先看 usage 中的 invocation ID、run/session ID、dispatch_started、error、started_at/ended_at；与会话当前调用、backend 日志和 OS 子进程核对。
2. 同时看 run.outstanding_cancellation、project_control 与所有未确认调用。进程消失、等待超时或收到取消请求均不能单独证明外部调用没有执行或没有计费。
3. 保留记录并确认旧执行的实际状态。当前版本没有通用的“一键清除 unknown”接口；若无法获得权威终止结果，应继续阻塞并人工调查，不能删除 usage、改数据库、重置预算或新建 Run 绕过保护。
4. 只有完整 output_saved 才能无模型恢复提交。修复存储/材料问题后重启兼容服务触发恢复；若相关运行已暂停，仍需按现有人工控制恢复，所有版本与 Fact Gate 条件会重新检查。

## 输入和证明追溯

从 usage.input_manifest_id/input_manifest_sha256 找到 `input-manifest-*` artifact，再核对 manifest 的 contract_ref、problem_version、role、full/delta 模式、missing_required 和真实 prompt/tool-context SHA。会话工作目录中的 `.mathcat-input-manifest.json` 是便利副本，可信依据仍是宿主记录和冻结 artifacts。

task_contracts 固定目标、来源引用和版本；usage.id 对应 invocation_records.id，其 payload 保存执行 capture、manifest_ref、backend 回执和冻结控制。action_receipts 通过 invocation_id 或 output_artifact_id 关联动作及产物；candidate 关联 proof_artifact_id，review 关联冻结 packet 和报告，Fact 只能由独立存储 Fact Gate 准入。

输入清单只证明宿主供给过什么。工具可查询不等于已注入 prompt；模型声称读过也不等于宿主确认。审核缺料必须保留 unresolved/inconclusive，不能自动接受。

## 通知与暂停

Store 克隆共享提交后 watch 通知；通知不是业务事实。调度器先订阅再扫描，仍按最新持久状态决定资格。其他进程提交、通知丢失或合并，由最多 5 秒兜底读补偿；更早的阶段/运行截止会提前唤醒。普通输入按首事件起 2 秒固定窗口合并，后续输入不会延长窗口；关键前提审核和紧急反馈绕过普通窗口，但不能绕过暂停、未知执行和取消确认。

同一会话只允许一个在途调用，总并发 4、辅助并发 3。暂停、改题或改派后的旧输出仍保存，但可能标记 stale。不要回滚到不能识别新回执的旧调度器，不做历史物理清理。

## 回归命令与依赖边界

在 `math-research-mvp` 执行：

```sh
cargo test -p research-core harness_
cargo test -p research-storage
cargo test -p research-worker-runtime
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release
```

在仓库根执行 `node --test capabilities/mathcat-research/scripts/research-tools.test.mjs` 验证角色工具权限。在 `math-lab-platfrom` 执行 `node --test test/assistant-*.test.mjs test/project-memory.test.mjs` 验证助手和记忆功能。

先构建 release，再在根目录执行 `node tests/update-http-smoke.mjs`。测试使用临时回环服务、隔离数据库和模拟模型，检查 Rust 与 Node 之间的传输、鉴权和启动流程。不会安装更新或调用真实模型。结果写入 `tests/results/update-http-*/receipt.json`。

## 故障验收矩阵

| 中断点/场景 | 回归证据 |
|---|---|
| prepared/dispatching，无完整输出 | harness_fault_matrix_before_output_does_not_reconstruct_model_calls；恢复 unknown、保留占用和对象计数，backend 零新调用 |
| output_saved，草稿随后改变 | harness_recover_after_output_saved / harness_recover_reopens_store_without_reading_changed_draft |
| 本地提交前失败、提交后重放 | harness_replay_candidate_and_partner_is_atomic / harness_replay_after_commit |
| 原调用过期、暂停、改派 | harness_output_persisted_but_stale / harness_stale_saved_output_settles_project_pause / harness_scheduler_reassignment_binds_new_generation |
| 多项目、重复通知、跨 Store 通知丢失 | harness_baseline_single_inflight 与 harness_scheduler_* |
| 来源撤回、审核缺料 | evidence22 / proof_tree23 / verification / role_context 现有回归 |
| 完整链路及作者续接顺序 | harness_end_to_end_partner_fact_and_author_continuation，检查 reviewer 提交游标早于作者第二次派发，并核对 manifest/contract/action/fact |
| 公共事件与私有输入 | harness_public_invocation_event_keeps_private_input_out_of_journal；原始输入仍实际供给模型，公共 started 事件只含引用 |
| 旧项目与旧 UI | storage harness_legacy 初始化兼容测试及平台 research-v2/research-context/human-collaboration 测试 |
