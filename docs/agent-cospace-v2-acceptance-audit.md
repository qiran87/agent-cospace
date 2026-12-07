# Agent CoSpace V2 acceptance audit

2026-12-01, updated 2026-12-02. Governing document: `../../agent-cospace-prd/AGENT_COSPACE_PRD_V2.md`.
Review mode: implementation audit against PRD §17. Environment: macOS x86_64,
PostgreSQL 17 in a disposable Docker container, loopback HTTP. The tests use
synthetic or repository fixture data, plus the owner's authorized local
WorkBuddy, Codex, Claude Code and OpenCode logs for source investigation.
Real-source uploads used disposable databases; the WorkBuddy test also deleted
its copied source before upload.
The focused recovery and formal-export paths have new end-to-end evidence below.
This audit does not declare the full T01–T48 product release accepted.
The development server advertises protocol `0–0` and is not a company release.

`局部` means a genuine subpath was tested, while another required part of the
same acceptance case remains missing. `未通过` means the required product path
has no implementation or no feasible full-path proof. `本次豁免验证` means the
user excluded that verification from this run; it does not imply completion.
None of those three states counts as passed.

| ID | 状态 | 已知证据或当前阻塞 |
|---|---|---|
| T01 | 局部 | 后台来源开关默认空；未授权时扫描一轮不读取原生正文且不生成档案，启用/暂停状态持久化在 DATA。实机首启自动打开 Data 设置，显示四种检测来源、读取类型、本地档案路径及单独的“开始本地采集”；未同意前主列表 0 条。GUI 经受限本机 socket 启用 Claude Code 后后台归档 81 条；逐来源暂停后档案仍在。新增全选已检测来源与手动添加来源 UI；独立进程测试以隔离 HOME/CODEX_HOME 验证检测到来源仍零归档，`start_detected` 后才形成唯一归档。仍需完成新按钮真实点击、全局无读取追踪及异常输入验收。公司共享独立确认另见 T11/T14。 |
| T02 | 局部 | 用户确认“Codex App”即 VS Code 插件，独立 Codex.app 不在本期范围。WorkBuddy 5.11.3 真实会话经本地 PostgreSQL 上传、第二账号读回：115 条主线、25 个子代理的 520 条消息一致，unknown=0。Codex 数据根确认为 `~/.codex/`：VS Code 插件 26.1120.50957 的独立样本 23 条消息，经公司端读回一致；新生成的 Codex CLI 0.171.0-alpha.13.2 会话标记 exec，7 条消息 unknown=0，经公司端读回一致。OpenCode 1.3.0 真库三条样本分别解析 17/7/6 条消息，unknown=0；其中一条经公司端读回一致。Claude Code 2.1.42 使用本机已有 GLM 配置完成原生 CLI 问答，新会话 2 条消息 unknown=0，经公司端读回一致；三条既有子代理会话也可解析且 unknown=0。真实日志临时副本经扫描器首轮归档 29 份、次轮去重 29 份，失败 0。后台有 30 秒补扫及文件变更事件监听，Codex 追加事件在 5 秒内形成修订的进程测试通过；桌面入口的实机操作与长期运行仍待验。详见 `native-source-evidence-2026-12-01.md`。 |
| T03 | 局部 | Codex JSONL 只截取完整事件，半行补完后形成下一修订；故意损坏的 OpenCode 来源报错时，Codex 来源仍完成归档；30 秒补扫及事件监听进程测试通过。来源和会话采集错误现持久写入 DATA；实机 Data 页在坏 OpenCode 库对应来源下显示“采集失败”及具体原因，重启后错误仍在。更多错误分类、修复后清除及各入口半行用例未验收。 |
| T04 | 局部 | OpenCode SQLite 使用在线备份取得一致快照，并仅归档所选会话的原始行；WAL 写事务未提交时的负例通过，真实 1.3.0 库三条会话导入成功。坏库来源的持久错误及桌面提示已验；其他数据库型来源和长期自动采集故障矩阵仍待覆盖。 |
| T05 | 通过 | Codex 会话含正文、工具调用和已采集图片，原生日志根删除后，本地 `show` 从 DATA 读回图片与工具事件；只从 DATA 重建 CACHE 索引后检索到该会话；正式数据集导出的附件对象逐一按 SHA-256 校验，工具来源定位与原始包一致，第二次导出字节稳定。Claude Code、WorkBuddy、OpenCode 的正式导出也在原生源删除后通过逐消息来源定位。实机 Wake 曾在暂停来源、删源、重启后点击详情仍从本机 IPC 读出完整消息；公司端已归档图片经服务端读回与显示。`formal_export.py` 联合回归通过。 |
| T06 | 通过 | 派生索引删除后可重建；实机在原生源文件已删除、Wake UI 缓存不存在的状态启动，从档案重建列表记录并打开 6 条消息。新归档将完整会话元信息保存在不可变解析修订；旧开发修订使用清单元信息回填。联合回归在来源文件已不存在、DATA 中同时保存来源开关、公司账号设备引用、共享绑定、逐条排除、待传修订与上一修订确认回执时，先损坏 CACHE 索引并验证拒开，再只删除 CACHE、重启归档并重建索引；正文和检索均恢复，上述 DATA 状态与回执逐项相等。`archive_roundtrip::search_index_rebuilds_from_archive_after_cache_deletion` 通过。 |
| T07 | 通过 | 独立进程在 raw/parsed 对象写盘并同步目录后、SQLite 清单提交前被杀；重启目录中无虚假已归档会话。新增按 SQLite 引用核对的未引用对象清理，独占 DATA 守护进程启动及每小时清理超过一小时的孤儿对象；测试立即清理崩溃遗留块后重新导入只产生一个修订，已引用对象不被删除且正文可读。 |
| T08 | 通过 | 显式导入只读指定文件；图片解析负例验证正文中的绝对路径、`../` 路径和外部 URL 均不解引用，白名单目录内的图片可以读取，指向目录外的符号链接被拒。修复了图片路径先校验再重开的竞态：Unix/macOS 从根目录文件描述符逐级 `openat` 且每级拒绝符号链接，定向用例在校验后替换末级文件与中间目录均拒绝越界读取。发现并修复桌面 Markdown 组件会自动加载正文图片 URL/本地文件的缺口；会话正文进入组件前按与组件相同的 GFM 解析规则移除图片节点、将原始 HTML 转为文本，并复解析确认不再有可加载节点，异常时按纯代码围栏显示；脚本类链接点击被拒。原生图片附件只从已归档字节渲染，恶意正文导出不会成为可执行结构。定向 Wake/适配器测试通过。 |
| T09 | 局部 | 默认单张图片上限改为 20 MiB；超限、不可获取及无法解析的图片计数写入不可变解析修订，白名单目录文件的缺失/超限/越界负例分别计数。仓库内 Codex 脱敏样本的外部图片 URL 经归档诊断为不可获取；实机 Wake 点击详情显示“附件不完整：1 不可获取”，追加未知事件形成第二修订后显示“未识别的原生事件：1”。暂停来源、删除源文件与 UI 索引、完全退出并重启后，两个提示仍从档案读回。新字段经隔离 PostgreSQL 上传与第二客户端读回字节一致。尚缺用户提高本地上限、文件权限不足与文件缺失的细分及各入口完整性矩阵。 |
| T10 | 通过 | 已归档源文件消失、空文件截断、暂时无读取权限均记录不同故障状态并保留旧修订；恢复有效改写后生成新不可变修订且旧版仍可读，故障提示清除。进程内真实文件采集测试通过。 |
| T11 | 通过 | Wake 实机用独立测试账号登录后，项目可见但无上传；点击“检查共享范围”并提交确认后才建立绑定。真实 PostgreSQL 双客户端核对登录后零绑定、零上传，确认后才发布。登录错误和断线行为由其他验收项继续覆盖。 |
| T12 | 局部 | 确认共享前同步扫描并记录已归档会话基线；扫描报错时拒绝激活绑定。等待基线状态及超大来源渐进扫描仍缺。 |
| T13 | 通过 | 默认仅新建模式只自动纳入基线后首次发现且有可信创建时间晚于确认时间的会话；旧会话续写、晚发现旧会话和时间不明均不入队。规则测试、Codex 新会话 PostgreSQL 上传读回、旧会话 Wake 逐条手动纳入及后续修订同步通过；没有可信原生创建时间的适配器保持保守留本地。 |
| T14 | 通过 | Wake 实机确认页展示完整会话跨目录提示、原始事件与附件范围；选择“现有及新建会话”、逐条点击“排除”并提交后，只有未排除会话进入持久队列并发布，隔离 PostgreSQL 公司端读回与排除状态一致（`wake_gui_exclude`）。双客户端联调另验：后来发现的旧会话按已确认范围发布；活跃绑定中新增排除先本地停传、经服务端封锁旧代次再恢复其他会话，排除者的后续修订不上传，同项目其他会话继续同步，已有公司副本保留且需另行撤回。 |
| T15 | 通过 | “仅新建”绑定下，旧会话不会自动发布；Wake 从已确认绑定进入本地会话预览，明确提示整条历史范围，逐条点击“确认共享完整历史”后才入持久队列。隔离 PostgreSQL 联调核对完整旧历史上传、第二客户端读回及后续新修订自动同步；过期预览被拒绝。实机 GUI 点击与服务端回读通过。 |
| T16 | 局部 | 目录预览按组件匹配且不读取正文；Wake 实机已点击完整会话提示、逐条排除和公司确认（T14）。新增重叠绑定回归：已分配会话维持原绑定，新会话按最长目录前缀入队，父目录恢复共享也不会抢走子目录会话；隔离 PostgreSQL 读回验证父、子项目归属。会话后续切换目录、移动目录映射与重归类的完整桌面操作仍未验收。 |
| T17 | 局部 | 已确认发布到 P 的会话即使解除旧绑定，也不能被 Q 的“现有及新建”绑定自动纳入；本机持久队列在首次确认、恢复绑定和新修订采集三处阻断跨项目自动披露。真实 PostgreSQL 联调验证 Q 的自动历史绑定被拒、仅新建绑定零发布、逐条明确纳入后 Q 得到不同的发布 ID，P 副本仍可读；本地删除后 P/Q 公司副本均保留。`wake_gui_cross_project` 实机点击中，Wake 确认页提示 P 已有副本且会保留；Q 仅新建绑定时零发布，逐条点击“确认共享完整历史”并同步后 P/Q 均可读。桌面改目录映射与直接撤回 P 再发布 Q 的实机流程仍待验收。 |
| T18 | 局部 | 两个独立本地守护进程分别经受限 IPC 与真实 PostgreSQL 完成确认共享、后台上传、项目列表、详情和搜索；撤销第二账号项目成员后其详情读取被拒。Wake 实机点击“打开项目”和“显示”后，看见服务端返回的会话、消息与图片；较大 PNG 由本地源经队列上传，再由公司详情读回并在 Wake 显示。图片格式/像素边界复用本地预览限制；分页和更完整的附件矩阵仍缺。 |
| T19 | 通过 | 真实 PostgreSQL 联调中，viewer 可经独立客户端读取、搜索和正式导出项目会话；创建发布绑定、撤回均被拒。未入项目的公司 admin 读取被拒，显式注明理由自授权并写审计后才可读。撤权后 viewer 的详情和正式导出再次被拒。 |
| T20 | 局部 | 添加、降级、移除成员、撤销设备和禁用账号的真实 PostgreSQL API 路径已验；新成员读历史、旧凭证拒绝、公司副本保留及安全记录恢复分别由 `server_http` 和 T39 覆盖。新增仅 admin 可见的分页账号清单和公司设备状态路径，并验证 reader 被拒。普通管理员仍缺桌面管理入口与角色交接闭环。 |
| T21 | 局部 | 最后一位 manager 降级/移除被拒；admin 显式自授权附理由写入项目审计已验，桌面管理流程未实现。 |
| T22 | 通过 | 真实 PostgreSQL 中，归档使旧绑定暂停且代次递增，旧待传提交与新绑定均拒绝，已发布内容仍可读；取消归档不自动解封旧绑定。客户端每轮上传前核对服务端代次与归档状态，事务性冻结旧绑定及待传队列。`company_archive_reconfirm` 覆盖归档、源文件续写、无上传重试、取消归档、显式复核、新绑定上传与同一公司发布更新。重跑 `wake_gui_archive_reconfirm` 时真实 Wake 界面显示项目“已归档”且同步不可操作；解除归档后项目显示“活跃”，旧绑定保持“复核后再共享”。实机点击“复核并重新连接”、选择“现有及新建会话”、点击“重新确认公司共享”和“立即同步”后，界面待传降为零；夹具通过 IPC/HTTP/PostgreSQL 核对旧绑定已取消、同一公司发布出现新修订、图片仍可读。 |
| T23 | 通过 | 对象先经真实 HTTP 上传，随后分别先移除成员、归档项目、撤销设备、禁用账号再提交旧上传，均被拒且无新增发布；每个独有孤立对象哈希不能通过已有有效发布下载。线程屏障分别使这四种收权与提交同时在途，服务端提交按用户→设备→会话→项目范围显式加锁，与凭证收窄顺序一致；真实 PostgreSQL 核对发布数量、收权后新事件拒绝与成员撤权后拒读。最新打包服务端在数据盘测试根连续四轮完整 HTTP 测试通过，最终与手动上传、正式双客户端和恢复代次联调联合运行亦通过。此前一次系统盘低于 1 GiB 导致 507，另一次并发提交返回 503；锁顺序修正后未再复现 503。 |
| T24 | 通过 | 正式本机队列持久化最新修订、重启后继续、后台每 5 秒处理；Wake 实机确认后显示 pending 到已确认及服务器确认时间，隔离 PostgreSQL 读回一致。`company_queue_faults` 用真实代理和 PostgreSQL 注入对象已被服务器保存但客户端收到 503、完全断网后修订入队并重启守护进程、提交成功但回执返回 503 三种故障；每次恢复后同一发布只有一份，最新修订与持久队列回执一致。服务端 507 容量拒绝时待传队列跨重启保留，详见 T33。`server_http` 并发重试同一 event_id 得到 201/200 同一回执，改内容复用同 ID 得 409 且原回执不变。 |
| T25 | 通过 | 本地序号事务递增，回到旧内容也不倒退；两条并发本地修订均保留原始内容，序号分别为 1、2。隔离 PostgreSQL 上两个不同事件同时提交相同序号，只有一条形成发布与回执，另一条返回 `revision_conflict`；较旧序号 2 与较新序号 3 并发提交后，当前版本始终为 3，旧序号晚到时拒绝且不覆盖内容。历史修订列表改为按来源序号排序，避免事务开始时间与提交顺序相反时误排。`archive_roundtrip` 定向测试及 `server_http` 真实 HTTP/PostgreSQL 联调通过。 |
| T26 | 通过 | Wake 已实机点击暂停/恢复按钮；暂停先落本地事务并阻止旧队列，服务端代次回执后才显示已暂停，丢响应以同一 operation_id 重试。真实代理断网时通过桌面同一 IPC 路径发起暂停，状态保持 `pending_pause`，新增本地修订未上传；恢复网络后服务端确认暂停，旧代次上传拒绝，暂停期间修订仍不发布；明确恢复后 PostgreSQL 最新修订读回。本地重启保留待确认状态；登出时未确认的恢复操作在重连后先核对回执并再次封锁，不能自动续传。真实 PostgreSQL 同时提交修订和暂停操作的竞态经线程屏障覆盖：允许暂停前已提交的修订，但暂停回执后新事件与旧代次上传均拒绝。Wake 显示最近服务器确认修订/时间和错误。 |
| T27 | 通过 | 公司撤回后详情/对象不可读。Wake 实机两次点击解除共享绑定，先显示已有公司副本需另行撤回，再由服务端确认旧代次封锁；未提交队列被清空，隔离 PostgreSQL 旧绑定上传被拒而已有副本仍可读。Wake“数据”页实机隐藏/恢复隐藏、两步确认删除和重新采集均通过；隐藏从本地列表移除但后台采集和公司发布继续，删除停用该源的自动再采集及待上传任务，保留原生源文件和已有公司副本；重新采集须明确点击且不自动恢复已解除的公司绑定。布局 7→8、守护进程重启及来源缺失/损坏的重新采集负例通过。 |
| T28 | 通过 | 旧备份恢复到空 PostgreSQL/对象根后先隔离；独立撤回安全记录重放后原 publication_id 仍不可读，同一提交 event_id 重试返回 409，旧绑定代次拒绝上传。撤回状态在本机跨重启保留，后续扫描不自动重发；Wake 实机两步撤回、显示 blocked 和待复核会话、按整条会话预览逐条确认重新共享，PostgreSQL 生成不同的新 publication_id，旧 ID 继续拒读。 |
| T29 | 通过 | 公司视图只保存在窗口内存；Wake 实机从公司端打开项目和会话，读到已上传的消息和图片。详情每 5 秒重验项目与发布权限，失败清空项目选择、详情、列表和搜索。缓存按实例、账号、恢复代次隔离，在线授权后才读取，按哈希复核；双客户端/PostgreSQL 联调覆盖缓存命中、损坏后重取、代理断网拒读并清理及撤权拒读，解析对象包含内嵌附件。重跑 `wake_gui`：点击切到“数据”再返回“公司”后项目及详情选择清空；公司详情可见时暂停隔离服务端，Wake 显示 `offline_or_unauthorized` 并清空公司项目和详情，缓存文件删除，服务端恢复后仍可读回发布。新增 `wake_gui_cache_revoke`：独立 reader 在 Wake 打开公司详情并生成缓存后，管理员经真实 HTTP/PostgreSQL 移除其成员资格；Wake 周期重验后清空项目和详情，缓存对象删除，旧 reader 经 IPC 取详情被拒，管理员仍可读原发布；真实 Wake 随后仍能打开本人本地归档会话及图片。搜索清理由同一错误分支执行，服务端搜索授权拒绝经双客户端测试。 |
| T30 | 局部 | 公司刷新令牌存 macOS Keychain，DATA 仅持引用；切换登录前先停止旧队列并退出旧连接。重启后真实 Keychain 刷新、登出后拒读通过。同机从管理员切换为读者后，旧绑定转为 suspended、不可继续上传且新账号无旧项目可读。新增按实例与用户名持久记录非密钥设备 ID；切换读者、登出、重启守护进程后，管理员重新登录复用原设备但旧绑定继续 suspended。另一账号复核与过期预览均拒绝；明确复核后先经服务端确认取消旧绑定，再创建新绑定，新会话仅从新绑定上传，隔离 PostgreSQL 读回通过。Wake 增加“复核并重新连接”入口和完整会话预览、历史模式及逐条排除；尚缺真实 GUI 点击纵切和不同公司实例切换联调。 |
| T31 | 局部 | 真实守护进程在同 URL 的恢复代次变化与新实例切换后，事务性持久冻结旧绑定和旧待传队列；重启仍显示 `restore_changed` / `instance_changed`，重新登录不能自动补传。恢复代次的同目录新绑定需要逐条确认，确认后 PostgreSQL 才收到新修订；新实例登录后项目列表为空。队列在上传前再次核对实例 ID 与恢复代次，封闭首次授权和实际上传间的窗口。Wake 已显示两种明确状态；尚需实机 GUI 点击与真实恢复产物的联合纵切。 |
| T32 | 通过 | PostgreSQL 持久游标按用户、恢复代次和授权范围绑定；首次、伪造、90 天过期、授权新增、撤权后同角色重新加入均返回重同步。发布与撤回事件按提交顺序增量分页，客户端从公司 API 拉取并更新在线视图；`server_http`、`company_connection` 和 `recovery` 联调通过。 |
| T33 | 通过 | 本地低磁盘保护保留已提交修订；服务端低于预留空间时 readiness 为 503、新对象上传为 507，既有发布仍可读。单对象与附件上限经 info 公告，超限请求返回 413；客户端按附件上限生成共享解析流，原始事件哈希不变，远端读回 `policy_excluded`。后台队列收到真实 507 后仍为 pending，重启后保留尝试次数且无虚假发布；另验证 DATA 搬迁后待传状态仍在。 |
| T34 | 通过 | 正式导出的合成 Codex `final_answer` 样本产生 `native_confirmed`；无该原生标记的 Codex/Claude/WorkBuddy/OpenCode 保持 `unknown` 且仅有候选。WorkBuddy 单条消息 `completed` 不再误判为回合最终回复。Wake 本地正式导出菜单和保存对话框实机通过。 |
| T35 | 通过 | 四个来源正式导出包含逐消息 JSONL 字节区间或 SQLite 表/记录键、工具相关记录、稳定消息与回合 ID、原始包/附件/哈希/Markdown；删源后重复导出稳定，Claude/WorkBuddy 子代理原始分支一并导出。未知原生事件逐条定位到原始字节区间或 SQLite 记录键，按原生顺序与规范化消息排列；夹具覆盖表外类型、完整坏 JSONL 行和 OpenCode 表外 part。诊断数量与定位数量不符时正式导出拒绝完成。 |
| T36 | 通过 | 第二账号通过真实 PostgreSQL HTTP 下载公司正式数据集；代理在首块后移除项目成员，后续鉴权失败，临时目录被丢弃且目标路径不存在。Wake 公司列表“导出数据集”保存对话框实机生成可校验产物。 |
| T37 | 局部 | 开发 schema 4/5/6→8 显式迁移、运行中拒绝迁移、旧版本拒绝新 schema 已验；客户端对 V1 与开发连接均检查三项基础能力、拒绝未知强制能力，且拒绝无协议交集，冻结样例证明未知可选字段可忽略。正式绑定队列移除误用的开发服务端限制，手动 `push-dev` 仍限开发服务端；该 V1 分支尚无真实 V1 服务端测试。新增按本人事件 ID 查回执、按当前项目授权分页查历史修订；真实 HTTP/PostgreSQL 验证跨账号查回执拒绝、无权或已撤回修订拒读、两修订分页顺序。新增由 Rust 线上类型生成的开发版 OpenAPI，覆盖当前 38 条路径、44 个操作和 50 个 schema；测试核对生成物、引用及服务端路由路径清单。该文件显式标注开发协议，尚未证明 PRD 未实现路径、所有 HTTP 错误状态或 V1 兼容性。服务端仍标记开发协议 `0–0`；正式 V1 契约及升级备份/回滚门禁未完成。 |
| T38 | 局部 | 本机服务使用 DATA 内的单实例文件锁和仅属主可连的 Unix socket；第二服务进程被拒、进程退出后可重启，GUI 已接入本机 IPC。实机关闭设置和主窗后，桌面保留 0 窗口且后台服务仍运行；⌘Q 后两进程退出并移除 socket。独立进程测试覆盖授权、暂停、重启持久化、归档详情及 shutdown。半途断开的客户端不会使服务退出；请求按换行完成，客户端保留写端等待回复的回归测试通过。全工作区并行测试复现 socket 文件已出现但尚未接受连接时的 `Connection refused`；本机 IPC 与公司纵切的测试启动门槛改为真实 `Sources` 往返，定向 4 项并行测试重跑两次通过。此前另一次读取公司状态返回的 `Resource temporarily unavailable` 仍未复现或定位；异常退出恢复、完整 IPC 命令和长期运行仍待验收。 |
| T39 | 通过 | 停服备份 PostgreSQL 与对象并记录安全日志检查点；备份后撤回、移除成员、变更凭证、撤销设备；恢复到空库后新恢复代次、旧会话失效、旧绑定封锁。缺少安全日志时恢复拒绝；完整记录在隔离中重放，解除后撤回与撤权仍有效。隔离期间普通登录/读回均 503；本机管理员重置需显式确认标志并写审计；普通账号在备份后变更过凭证的，必须管理员重置新口令后才能启用，旧口令拒绝。Docker PostgreSQL 17 实测。 |
| T40 | 局部 | 客户端后台每 60 秒发送带发送时间的认证心跳，首次同步立即发送；服务端按有效接收时间的 180 秒窗口计数，181 秒前的积压心跳返回 `stale_heartbeat` 且不能恢复在线，新心跳才恢复；撤销设备后立即拒绝。真实 HTTP 和 PostgreSQL 时钟注入用例已验。Wake 管理员设备清单已实现；实机关闭程序后的窗口到期显示仍待验收。 |
| T41 | 局部 | 新服务端无官方服务集成；完整客户端出站流量未审计。 |
| T42 | 通过 | 已移除 Wake 旧会话菜单中会移动原生日志的入口及执行函数。逐项检查本期 Wake 公司/数据设置、IPC 请求、公司 HTTP 路由、后台采集与同步任务和交付文档；本期入口只有读取、采集、归档、共享、权限、恢复及导出，无任务执行、Agent 市场或 LLM 总结占位命令。旧 Wake 的 CLI 插件市场说明、原生会话中已有摘要的只读展示不属于 CoSpace 新能力；开发状态文档明确标注未通过项目，未宣称未验证来源稳定支持。 |
| T43 | 局部 | 新档案位于独立 DATA、归档检索索引位于 CACHE；Wake 过渡期主列表索引也已从旧 Wake DATA 移到 Agent CoSpace 独立 CACHE 的 `wake-ui-index.sqlite`，目录和库文件仅属主可访问。实机 Data 设置页显示实际路径；全新隔离 DATA/CACHE 首启主列表 0 条，启用后两个计数均为 81。新增独立 HOME/CODEX_HOME 进程测试：首次采集和删 CACHE 重建后，原生文件字节、旧 Wake/Vibex 目录及哨兵字节均未变化；DATA/CACHE 目录和 SQLite 文件权限仅属主可访问。测试还发现中文短语的 FTS 漏命中，已加入字面子串回退并在重建前后检索。长 DATA 路径的短运行路径、权限与实机删缓存恢复已验。完整服务端暂存目录和对象目录的越界符号链接/竞态矩阵仍待验；DATA 搬迁由 T44 验收。 |
| T44 | 通过 | 离线 DATA 搬迁校验 SQLite、对象哈希、公司账号引用和待上传队列；中断于指针切换前旧根仍可读，成功后 CONFIG 只选新根且旧根拒开。Wake 实机两次确认后设置页显示新根；发现并修复小栈线程复制缓冲区溢出。512 KiB 栈再次搬迁、未来布局 999 拒写且版本未变、导出写入临时文件后故障不留下目标或临时半成品的回归测试通过。 |
| T45 | 本次豁免 Docker 验证 | 服务对象根与安全根分离，停服备份/空目标恢复已核对两者；安全记录缺失时阻断恢复，恢复隔离时对象下载拒绝。剩余项是 Docker Compose 分卷部署检查，归入用户明确豁免的 Docker 镜像部署验收；不等同于已完成部署。 |
| T46 | 通过 | 独立锁文件从干净服务端源码构建 macOS x86_64 release 包，SHA-256 校验通过；解压到 `/tmp` 后仅以包内二进制执行 schema 8 `init`、`doctor`、`serve`，真实 PostgreSQL 与两个独立客户端完成不同账号发布、读回、搜索、撤回。重启包内服务后，管理员仍能读取有效发布，已撤设备的旧令牌及曾禁用账号的旧令牌均失效，重新登录的无权账号仍被拒；对象根与安全根在重启后保留。包仍标明开发协议 `0–0`，不代表 V1 产品发布。 |
| T47 | 本次豁免验证 | 用户明确允许不验证 Docker 镜像部署；Linux Docker/Compose、GitHub 镜像发布及摘要部署未实现，因此不能记为功能完成。 |
| T48 | 通过 | 停写后从 PostgreSQL A 一致备份到空 B，复制独立对象/安全根，重放安全记录并重置管理员，核对项目、成员、修订、回执与新恢复代次后切换活动配置。联调覆盖同库新地址校验、空库拒绝冒充、源/目标目录重叠预检拒绝、切换前中断仅 A 可用、切换后中断 A/B 均拒绝、显式最终核对后 B 读回有效发布且旧撤回/撤权仍生效、旧账号会话失效及第二写者拒绝。 |

## 2026-12-02 company workflow evidence

- 窗口焦点稳定后的复核：`wake_gui_archive_reconfirm`、`wake_gui` 和两轮 `wake_gui_cache_revoke` 均在真实 Wake 界面点击并由隔离 PostgreSQL 夹具核对；`server_http`、`company_connection` 与 OpenAPI 路由/生成物一致性定向测试重新通过。T22、T29 改为通过。重新检索 Wake 设置与本机 IPC，仍找不到普通管理员的账号/成员/设备管理操作或最后 manager 的桌面交接流程，T20/T21 保持局部。运行中的服务端仍在 `/info` 公告 `protocol_min=0`、`protocol_max=0`、`development_only=true`，OpenAPI 仍标记开发版；正式 V1 错误契约和升级备份/回滚门禁未完成，T37 保持局部。GUI 夹具已把公司对象缓存隔离在临时测试根，避免测试对象留在用户日常 CACHE。
- T22 原型决策：沿用真实 Wake 公司设置页纵切验证归档只读提示与重新确认。`company_archive_reconfirm` 在真实 PostgreSQL 中验证归档后旧队列不再尝试、已发布记录保持可读、取消归档不自动补传，以及显式复核后新绑定更新同一发布；`server_http` 验证跨账号/跨设备拒读。焦点稳定后重跑 `wake_gui_archive_reconfirm`，真实点击从归档只读、解除归档后的复核页、历史范围选择到重新确认及立即同步均成功；夹具核对旧绑定取消、新修订和图片读回，T22 改为通过。
- T43 新增隔离 HOME/CODEX_HOME 的真实守护进程测试，核对首次采集和删 CACHE 重建均不改写原生文件或旧 Wake/Vibex 目录，DATA/CACHE 及 SQLite 权限仅属主。测试发现中文子串在默认 FTS 分词下漏命中，加入字面子串回退后在重建前后均可检索。服务端对象目录的完整越界矩阵仍未验收。
- T30 原型决策：复用 Wake 的真实共享预览纵切，增加 suspended 绑定上的“复核并重新连接”；用真实本机 IPC、Keychain、HTTP、PostgreSQL 与第二账号验证状态及后果。该数据库/IPC 纵切不能证明 GUI 可点击性。`company_connection` 在账号切换、守护进程重启后验证原设备复用、旧队列冻结、他人及过期预览拒绝、旧绑定服务端确认取消、新绑定独立上传并读回；完整 GUI 交互与不同公司实例仍须另验。
- T06 在 `archive_roundtrip` 增加同一 DATA 含两条会话、来源开关、公司身份引用、共享排除与绑定、一条待传新修订及上一修订回执的联合用例；损坏 CACHE 索引会拒开，删除 CACHE 后重启并重建，所有状态和检索读回一致。结合此前 Wake 缓存删除后的实机重建证据，T06 标为通过。
- T08 代码核对发现 GPUI Markdown 文本组件会把图片节点作为文件/远程资源自动加载；Wake 原生产正文入口统一经过 `untrusted_markdown::sanitize`，其 GFM 解析选项与组件默认一致。定向测试覆盖本地和外部图片、引用图片、HTML `img`/`script`、中文偏移与代码围栏；修正结果再次解析没有图片或 HTML 资源节点。附件文件使用逐级拒绝符号链接的描述符打开，校验后替换末级或中间目录的测试通过。已归档附件仍由独立字节对象显示。
- T05 `formal_export.py` 在 Codex 夹具里加入工具调用与可搜索正文，归档后删除整个原生来源根；同一条会话随后经 CLI 本地详情、重建索引检索及正式导出逐项读回，附件字节哈希和工具事件均存在。其他三个来源继续在删源后通过正式导出及来源定位，结合此前 Wake 实机删源详情读回证据，T05 标为通过。
- T24 `company_queue_faults` 在真实本机 IPC/HTTP/PostgreSQL 链路上故障注入：对象上传已落库但回包伪造 503，完全断网时保留新修订并重启客户端，恢复后继续同步，以及提交已落库但回执伪造 503。最终一条发布对应各次最新修订，没有重复发布；另由 `server_http` 验同事件并发重试原回执与改内容冲突。结合既有容量 507 待传重启和 Wake 队列状态实机证据，T24 标为通过。
- T26 在同一故障代理上断网发起暂停，IPC 状态仅为 `pending_pause`；恢复连接取得服务端代次回执后旧代次上传拒绝，暂停时新增两轮本地修订均不发布，明确恢复后最新修订读回。`server_http` 新增真实 PostgreSQL 并发提交/暂停线程屏障，验证暂停回执后新事件拒绝且暂停前已完成的回执仍可幂等读回。结合此前 Wake 实机在线暂停/恢复点击及掉线后状态显示逻辑，T26 标为通过。
- 本轮 T29 原型决策：保持现有 Wake 真实纵切，针对在线详情、页面切换、断网与撤权检查实际 UI、IPC、HTTP、PostgreSQL 和刷新后的状态；本机测试源与测试公司实例为隔离夹具。开发缓存经过双客户端/PostgreSQL、代理断网、损坏对象及撤权负例。焦点稳定后重跑 `wake_gui`：真实点击打开公司详情，切到“数据”再返回“公司”后选择清空；公司详情可见时暂停隔离服务端，周期校验清除详情和列表、显示离线状态，对应对象缓存文件消失。新增 `wake_gui_cache_revoke` 两轮：reader 在公司详情可见时被移除项目，Wake 清空公司视图，缓存对象消失，IPC 拒读；保持夹具运行时再次点击本人本地会话，正文与图片仍可读。按 T29 所列断网/撤权及本人档案继续可用的验收口径，T29 改为通过；独立下载附件的格式矩阵仍归 T18。
- T25 新增同时本地归档修订和真实 PostgreSQL 的相同/乱序来源序号并发提交；旧事件晚到不会让当前版本倒退，历史列表按来源序号排序。`server_http` 与 `archive_roundtrip` 定向通过，T25 标为通过。T38 测试门槛由“socket 文件存在”改为真实 IPC 应答，解决并行测试中的启动竞态；历史 `Resource temporarily unavailable` 仍单独保留未定位。
- T37 新增开发版 OpenAPI JSON 及源码生成命令；Rust 类型生成 50 个 schema、服务端 38 条路径及 44 个操作，测试核对生成物、所有引用和路由路径。`cargo test --locked --offline --workspace`、真实 PostgreSQL `company_connection` 与 `server_http` 全部通过；`company_connection` 在阻断非 loopback HTTP(S) 代理的环境下仍通过。正式 V1 协议与完整错误契约仍未验收。
- 本轮最新源码的 `cargo test --locked --offline --workspace` 通过（既有忽略项除外）；最新本机 release 包 SHA-256 为 `d34bbdb56cdaa4a3847f608a10cfccf7ea0186dcc40d259222a12cf7fa53cd98`。解压后包内二进制在独立数据盘测试根经 `server_http`、`archive_to_company`、`company_connection`、`company_epoch_freeze` 真实 PostgreSQL 联调全部通过；正式队列取消误用的开发服务端限制，并在上传前再次核对实例与恢复代次。此结果仍不能代替真实 V1 服务端验收，协议仍为开发版 `0–0`。
- T31 同 URL 恢复代次变化及新实例切换的守护进程纵切 `company_epoch_freeze` 通过，验证持久冻结、重新登录不自动补传、明确新绑定后才重传与新实例不继承旧项目。T40 旧心跳在 181 秒后拒绝、离线设备不能靠积压包复活、新心跳与撤设备路径经服务端 HTTP/PostgreSQL 验证。T37 新增事件回执和历史修订 API 的真实鉴权、分页和撤回负例由 `server_http` 验证；同一脚本完成 T23 的先收权拒绝、并发顺序与独有孤立对象不可下载测试。正式 OpenAPI 与完整 V1 发布契约仍缺。
- 本轮定向回归：`cargo test --locked --offline --workspace` 全部通过（仓库既有忽略项除外）；`run_local.py archive_to_company server_http company_connection recovery relocate_db capacity attachment_policy company_capacity` 八项真实 PostgreSQL 联调通过。搬迁前新增目标安全根嵌入源根的拒绝测试，避免递归复制；容量 507 待传及原始数据不变的附件策略从独立守护进程复测。`cargo fmt --all -- --check`、Python 语法检查与 `git diff --check` 通过。
- T46 从独立服务端源码和锁文件打包，SHA-256 为 `dfcb6cc44c3584aab671990c660ba59f1d46540c61db4c427ef406bf63a5917d`。解压包内 release 二进制在 `/tmp` 工作目录经 `archive_to_company`、`server_http`、`company_connection` 联调通过；随后单独复测服务端重启后的发布及对象读回、撤销旧令牌和无权账号拒读。测试命令使用 `AGENT_COSPACE_SERVER_BINARY` 指向解压二进制，跳过 Cargo 构建。协议仍为开发版 `0–0`。
- T42 范围核对：审阅 `crates/wake/src/settings.rs`、`crates/wake/src/local_archive.rs`、`crates/agent-cospace-daemon/src`、`crates/agent-cospace-server/src` 的 UI、IPC、HTTP 路由与后台入口，并对任务执行、市场和 LLM 总结命令做全目录检索；没有本期可调用占位功能。旧 Wake 只读索引所称“摘要”是原生日志内容或工具输入预览，旧插件市场安装文案不是 Agent CoSpace 的产品市场。仓库文档仍以开发状态陈述未验收来源。
- 本轮再次运行 `cargo test --locked --offline --workspace`、`python3 tests/e2e/run_local.py archive_to_company server_http company_connection recovery`、`python3 tests/e2e/formal_export.py`，均通过。`cargo fmt --all -- --check`、`git diff --check` 与三个修改过的 Python E2E 文件的语法检查通过。
- `python3 tests/e2e/run_local.py wake_gui_local_delete` 使用真实 Wake 点击“从本地列表隐藏”“取消隐藏”“删除本地档案”两步确认和“重新采集本地档案”，监视本地状态及列表变化，并在真实 PostgreSQL 核对原发布仍可读取；原生日志保留。`python3 tests/e2e/run_local.py company_connection` 另在活跃公司绑定中隐藏会话、追加原生事件并检查服务端修订继续前进，随后取消绑定与删除本地档案，旧公司副本保持可读。`cargo test --locked --offline --workspace` 全部通过（既有明确忽略的测试除外）。
- `python3 tests/e2e/run_local.py company_connection` 还验证了 T17 的跨项目安全路径：P 已发布后解除绑定，Q 的自动历史纳入被拒；Q 的仅新建绑定不发布旧会话，随后显式逐条纳入才形成另一份公司发布，P/Q 副本均仍可读。`sharing_preview` 回归覆盖已发布旧绑定取消后的本机拦截。`python3 tests/e2e/run_local.py wake_gui_cross_project` 通过实机点击验证：Wake 提示 P 的旧副本保留，Q 仅新建绑定保持零发布，用户逐条确认完整历史并点击同步后，PostgreSQL 出现另一发布 ID 且 P 仍可读。桌面目录重归类及撤回旧项目的分支仍未实机验收。
- T27 原型决策：采用真实 Wake 桌面纵切处理隐藏、恢复隐藏、删除警告和重新采集的状态与操作歧义；夹具只隔离本机源文件及数据库，实际操作经过 UI、IPC、后台采集、公司 HTTP、PostgreSQL 和读回。该证据验证 T27 四种独立后果，不证明其他未通过的公司同步及容量情形。
- 本轮新增取消绑定的桌面纵切：`python3 tests/e2e/run_local.py wake_gui_cancel` 通过。Wake 设置页实机点击“解除共享绑定”后先出现已有公司副本的明确提示，第二次确认后显示已解除；测试再从真实 PostgreSQL 核对旧绑定代次拒绝上传、已有发布仍可读取。档案布局 6→7 迁移保留原绑定并支持解除后重新确认同目录；未来未知布局在修改 SQLite 文件前拒绝打开。随后补充清空未提交队列并通过 `sharing_preview` 回归、`archive_roundtrip` 迁移测试和 `company_connection` 的 PostgreSQL 复测。
- 重叠目录联调新增父目录和子目录两个公司绑定、原会话归属保留、新会话最长前缀选定以及父绑定暂停/恢复后不抢走子项目会话。`sharing_preview` 回归覆盖了重复自动纳入和手动纳入拒绝。管理账号的 `/auth/me` 返回角色；客户端同步心跳后，服务端设备状态为在线。IPC 改为按换行完成请求后，`local_ipc` 三项及 `company_connection` 再次通过。
- 本轮回归：`cargo test --locked --offline --workspace` 全部通过（一个既有实时 GitHub 测试按原设定忽略）；`python3 tests/e2e/run_local.py archive_to_company server_http company_connection recovery` 四项通过；`python3 tests/e2e/formal_export.py` 通过；`cargo test --locked --offline -p agent-cospace-daemon --test local_ipc start_detected_requires_consent_and_archives_only_after_it` 通过。格式和差异检查通过。回归期间修正了布局 6 迁移测试的旧版本断言及 Wake 中文语言包的失效键。
- `python3 tests/e2e/run_local.py company_connection` 验证仅新建绑定不会自动上传既有会话；手动纳入要求匹配当前预览快照，随后完整旧历史可从公司详情读回，新增原生事件形成后续公司修订。`python3 tests/e2e/run_local.py wake_gui_manual` 在独立 Wake 进程中，实机点击“复核本地会话”与该会话的“确认共享完整历史”；真实 PostgreSQL 得到一份发布，队列回执变为 confirmed，公司详情读回图片字节。
- `python3 tests/e2e/run_local.py company_connection` 还验证两条已发现会话中逐条排除一条，只有未排除者发布；后发现同目录旧会话仍纳入。再次从活跃绑定排除一条已发布会话后，真实服务端代次连续完成暂停与恢复，被排除者追加原生事件不改变公司发布修订，另一会话追加后仍正常同步。
- `python3 tests/e2e/run_local.py wake_gui_exclude` 在独立 Wake 进程中经真实点击选择“现有及新建会话”，逐条排除其中一条后确认共享；测试守护进程和公司 HTTP 接口证实仅另一条会话有持久队列与发布，排除状态保存，图片字节由公司端读回。
- `cargo test --locked --offline -p agent-cospace-daemon --test collector_source_state` 在已归档 Codex 会话上验证：删源显示 `source_unavailable`、空文件显示 `source_truncated`、临时移除读权限显示 `missing_permission`，三者均保留旧修订；写回有效改写生成新修订并清除故障状态。
- `cargo test --locked --offline -p agent-cospace-daemon --test crash_recovery` 在对象写完、清单提交前杀进程，验证没有虚假档案；清理未引用对象后重试生成唯一修订，再次清理不会删除已引用对象。
- T15 原型决策：使用真实 macOS 桌面纵切验证共享确认入口与状态转换，夹具仅隔离测试数据；IPC、HTTP、服务端权限、PostgreSQL 持久记录和读回均是真实边界。该切片能证明手动纳入，不覆盖 T01–T14 或其他验收项。
- `python3 tests/e2e/run_local.py recovery` passed with a stopped PostgreSQL 17 server backup, an independently retained safety journal, empty-target restore, isolation, replay and release. It checked four post-backup reductions, missing-journal rejection, old tokens/bindings/commit IDs, and an explicitly confirmed new publication ID. A local-only admin reset required `--confirm-isolated-reset` and invalidated its former password.
- `python3 tests/e2e/run_local.py company_connection` passed after adding persistent per-source withdrawal suppression. A withdrawn source stayed blocked after daemon restart and a new native event; a stale preview was rejected; explicit re-share produced a new publication ID while the old ID remained unreadable. `python3 tests/e2e/run_local.py wake_gui_reshare` passed with real macOS clicks through two-step withdrawal, the binding's withdrawn-session review, full-session preview and re-share confirmation. The fixture watcher checked PostgreSQL publication transitions and local queue/suppression state.
- `python3 tests/e2e/formal_export.py` passed for Codex, Claude Code, WorkBuddy and OpenCode. It checks each normalized message's byte interval or database record key against exported raw bytes, related tool-call IDs, stable repeat output, subagent raw branches, a reliable Codex final marker and conservative unknown final cases.
- The formal-export test now inserts unknown native events and a malformed complete Codex line. It checks every unknown row's exact source reference, original order, count and stable repeat output, including an OpenCode unknown part record.
- With the owner's authorization, temporary copies of three real sessions per source (Codex, Claude Code, WorkBuddy, OpenCode) were imported and formally exported without printing their contents. All twelve selected exports passed. Real WorkBuddy leading context plus user text exposed a shared-record lineage case; a synthetic split-record regression now covers it. Real Codex child-thread inherited history exposed a derived marker case; it now maps to the archived native prefix rather than inventing an event ID. Two additional old Codex files in the sampling pool were rejected at import because the current adapter did not accept their source shape; they were outside the three accepted samples.
- `python3 tests/e2e/run_local.py company_connection` now also verifies an online formal company export and a reader removed after the first object chunk: subsequent authorization fails and no destination is installed.
- An isolated Wake GUI run used the actual local and company Save actions to write two formal dataset folders and verified their format, messages and raw checksums. The test destinations were then removed.
- `python3 tests/e2e/run_local.py company_connection` passed against a disposable PostgreSQL 17 server. It starts two independent local daemons, uses macOS Keychain login and restart refresh, confirms full-history and default new-only bindings, waits for background upload receipts, checks project/detail/search readback, verifies pause/resume ordering, and removes reader membership to verify denial.
- `cargo test --locked -p agent-cospace-daemon --test sharing_preview` passed three tests, including restart-persistent pending pause, safe new-only admission and exclusion of untrusted creation time. Archive layout 3→5 migration preserves old bindings while allowing a new account to confirm the same directory.
- `python3 tests/e2e/run_local.py wake_gui` passed with an isolated Wake process and disposable PostgreSQL 17 service. Real macOS clicks opened Company settings, logged in, reviewed the directory, selected existing and new sessions, submitted confirmation, waited for `1 pending` to become `0 pending` with a server receipt, opened the company project and displayed the published session. The harness independently verified the UI-created binding and PostgreSQL publication. A later run replaced one 1×1 fixture image with the repository's 640×640 PNG; the GUI displayed the large image, and the harness checked that company detail read back the same image byte length. The isolated Wake process and database were stopped afterward.
- The company server still advertises development protocol `0–0`; this evidence does not establish V1 release acceptance or close T01–T48.

## Current real boundary evidence

- `cargo check --locked -p agent-cospace-server -p agent-cospace-daemon` passes.
- `cargo test --locked -p agent-cospace-daemon --test local_ipc` passes a
  real service process check for owner-only consent, a disconnected IPC
  client, exact native source identity, restart, source removal, and shutdown.
- `cargo test --locked -p agent-cospace-daemon --test crash_recovery` kills a
  separate importer exactly after object persistence and before catalog commit,
  then verifies no false archive and successful retry.
- `cargo build --locked -p wake` passes. A real macOS GUI click opened an
  archived Codex fixture with six messages after source pause, source deletion,
  full app exit, and restart. The transient archive and screenshots were removed
  after verification.
- A separate real macOS GUI run deleted both the synthetic native source and
  the entire UI cache before startup. The archive repopulated one Wake list row
  and the detail displayed six messages. A 100-character DATA component used
  the short owner-only `/tmp` socket in a real process test.
- `cargo test --locked -p agent-cospace-archive` passes eleven tests, including
  revision sequence ordering, layout 1/2 → 5 migration, and restart-persistent
  development upload identity.
- `cargo test --locked -p agent-cospace-daemon --test codex_boundary` passes a
  Codex half-line → complete-event revision test against a private snapshot,
  followed by source-deleted raw/parsed export from the archive.
- `cargo check --locked -p wake` and `cargo test --locked -p wake-core` pass for
  the unchanged desktop/source baseline; two environment-dependent Wake tests
  remain ignored by their existing declarations.
- `tests/e2e/archive_to_company.py` passes the actual fixture → independent
  archive → object upload → PostgreSQL commit → second-account HTTP download →
  checksum and JSON comparison → withdrawal denial path. Re-running `push-dev`
  returns the same publication. A proxy deliberately drops a later commit
  response after PostgreSQL commits; the next client process recovers the
  original receipt. PostgreSQL ends with one publication, two genuine
  revisions and two event receipts. A third revision is rejected after its
  existing binding is paused, so it cannot bypass the block by creating a new binding.
- `python3 tests/e2e/run_local.py archive_to_company` and the same runner with
  `server_http` reran both cases against separate disposable PostgreSQL 17
  containers after the archive parsed schema change. Both passed and the
  containers were removed.
- The same full path passes against the unpacked, checksummed macOS server
  package; a later restart preserves withdrawal denial.
- `tests/e2e/server_http.py` passes manifest mismatch rejection, parallel event
  retry, unauthorized read/download/search denial, withdrawal, member role
  reduction, project archival and device-presence checks.
- The schema 4/5/6 → 7 developer migration rejects a live writer, then succeeds
  with the server stopped. A migrated schema 5 database retained active
  publication readback and withdrawal denial; new refresh sessions also work.
- HTTP tests verify 15-minute access credentials can be rotated via 30-day
  refresh credentials, old access/refresh credentials fail, and a revoked
  device cannot refresh.
- HTTP tests verify an unjoined company admin cannot read a project, explicit
  self-authorization logs a reason visible in project audit, and disabling a
  user revokes access/refresh while retaining their company publication.

## Handoff and prototype decision

The authoritative chain is native source → local immutable archive → explicit
development client → company HTTP policy → PostgreSQL/object store → second
development client. The next product slice needs a real GPUI desktop vertical
slice with consent, binding confirmation, status, upload queue, and company
readback. A flow diagram can settle navigation, but cannot prove durable
authorization or restart behavior; the existing CLI test proves the transport
contract only. Do not present a screenshot or the development CLI as GUI
acceptance. Restore safety replay and migrations remain separate release gates.
