# BoomFlow 本地化单机移植分析

> 参考项目：`D:\下载\BoomFlow-main`（BoomFlow v0.4.11，Tauri v2 + React 19 + Go 桥接 + Cadence SKILL/Tcl）
> 目标：把「软件架构 / skill 加载启动 / 通讯」本地化为单机桌面应用，**保留 Allegro↔SKILL 交互与 Capture 原理图交互**，去掉云端与市场等非核心依赖。
> 分析日期：2026-12-31　分析基于对源码的直接阅读（非 README 二手信息）。

---

## 0. 结论速览

**架构本质**：一套「桌面端不是启动者，而是发现者」的三层解耦架构。

```
┌──────────────────────────────┐
│ 桌面端 Tauri v2 (Rust + React)│   Rust ~7.3万行 src + 13 个 commands 模块 / 284 个 command
│  ToolRegistry · 按需加载视图   │
└──────────────▲───────────────┘
               │ TCP 127.0.0.1 (JSON-lines + challenge/HMAC-SHA256)
               │ 或 Windows Named Pipe v2（仅当前用户 SID DACL）
┌──────────────┴───────────────┐
│ Go 单二进制 bridge_server.exe │   Native/cadence_bridge_server（零依赖，4.6k 行）
│  --mode allegro / --mode capture│   对宿主 stdio 收发 + 对桌面端开服务 + 事件总线
└──────────────▲───────────────┘
               │ 宿主启动的子进程 stdio，行帧协议
               │ REQUEST: / RESPONSE: / EVENT: / PLUGIN:
┌──────────────┴───────────────┐
│ Cadence 宿主进程               │
│  Allegro: boomflow_bridge.il   │   ipcBeginProcess 启动 Go 服务
│  Capture: capture_bridge.tcl   │   Tcl `open "| $routerBin"` 启动 Go 服务
└──────────────────────────────┘
```

**关键认知（决定移植难度）**：

1. **Go 桥接服务是 EDA 宿主的子进程，不是桌面端的子进程**。Allegro 用 `ipcBeginProcess` 启它，Capture 用 Tcl `open "|..."` 启它。桌面端只做两件事：发现它（discovery 文件 + 端口探测 + `ping` 签名校验）、连它（短连接发命令）。
   → 所以桌面端崩溃/重启不影响 EDA 会话；EDA 关闭则桥自然退出。这个方向**必须保留**，反过来做（桌面端启桥）会让所有生命周期问题变复杂。
2. **通讯协议极薄**：桌面↔桥 = 每行一个 JSON；桥↔宿主 = `关键字:参数` 行帧。总计 4 种帧 + 1 种事件通道，没有 RPC 框架、没有 protobuf、没有 gRPC。
3. **SKILL 脚本不需要在 Allegro 启动时全部加载**：桥在启动时只载入 `boomflow.il` 入口，其余工具脚本由命令表达式自带"按需 load + 文件签名热重载"。这让迭代 SKILL 无需重启 Allegro。
4. **本地化单机 = 删掉 6 个联网模块**（OTA、遥测、立创商城、插件市场目录、外部搜索、社区二维码）即可，协议本身已经是纯回环，不依赖任何外部服务。

**工作量判断**：核心通讯与 SKILL 交互只涉及 4 个目录：

| 目录 | 核心文件 | 行数 | 能否整拷贝 |
|---|---|---|---|
| `Native/cadence_bridge_server/` | main.go + discovery.go + pipe_windows.go(+pipe_other) + dropbox.go + decode_acp_*.go | 4614（含测试）／生产约 3.6k | ✅ 直接拷贝 |
| `Cadence/allegro/` | boomflow_bridge.il | 2048 | ✅ 直接拷贝 |
| `Cadence/capture/` | capture_bridge.tcl | 2191 | ✅ 直接拷贝 |
| `Frontend/src-tauri/src/` | bridge.rs / bridge_pipe.rs / bridge_events.rs / install.rs / cadence_runtime.rs / session_scope.rs / settings.rs / models.rs / error.rs / util.rs | 约 5k | ✅ 拷贝后删减 |

其余 Rust 业务模块（footprint_hub 8.5k、auto_refdes 9.9k、quick_export 6.7k、resource_update 4k 等）和 39 个工具脚本属于"上层产品功能"，按需逐个接入，不影响骨架能否跑通。

---

## 1. 核心链路一：Allegro ↔ SKILL 交互（必须保留的核心）

### 1.1 启动时序（从 Allegro 启动到第一条命令返回）

```mermaid
sequenceDiagram
    participant A as Allegro PCB Editor(SKILL)
    participant IL as boomflow_bridge.il
    participant B as boomflow_bridge_server.exe(Go)
    participant R as 桌面端 Rust(bridge.rs)

    A->>IL: Allegro 启动读 pcbenv/allegro.ilinit → load(".../boomflow_bridge.il")
    IL->>IL: 不能在 ilinit 阶段同步起进程 → axlUIWTimerAdd 延迟 500ms
    IL->>B: ipcBeginProcess("... --mode allegro --instance-id X --design-name D [--runtime-id R]")
    B->>B: 选空闲端口(8331–8345) + 写 discovery json + 监听 Named Pipe v2 + 单行 JSON 服务
    B-->>IL: stdout 输出 "READY:<port>"
    IL->>IL: 记录 BridgeTcpPort，清就绪看门狗
    R->>B: TCP connect 127.0.0.1:<port>
    B-->>R: {"challenge":"<32位hex>"}
    R->>B: {"id","command":"ping","timeout":250,"hmac":HMAC_SHA256(key,challenge)}
    B->>B: 校验 HMAC → ping 由服务端直接应答（不打扰 SKILL）
    B-->>R: {"id","status":"OK","result":{"bridge":"boomflow-allegro-bridge","instanceId":..,"designName":..,"pid":..}}
```

需要留意的细节（都来自源码）：

- **延迟启动**：`boomflow_bridge_schedule_init` 用 `axlUIWTimerAdd` 延迟 `boomflow_bridge_deferred_init_ms = 500`，因为 `allegro.ilinit` 加载阶段起进程/建 UI 会出问题。
- **二进制定位**：`boomflow_bridge_resolve_server_binary` 依次找 `<root>/Cadence/boomflow_bridge_server.exe` → `<root>/Cadence/allegro/boomflow_bridge_server.exe` → `<root>/Cadence/runtime/<id>/Cadence/...`；都找不到回退 `node tcp_bridge_server.js`（旧版遗留，可砍）。
- **两种 ipcBeginProcess 调用**：一次传字符串回调名，一次传符号回调，兼容不同版本。
- **stdout 粘包**：`boomflow_bridge_on_stdout` 维护 `BridgeStdoutBuf` 按 `\n` 切行，不要假设一次回调 = 一行。
- **stderr 判失败**：匹配 "connection timeout / rendezvous timeout / cannot launch server / failed to start on" 关键词，因为 `ipcBeginProcess` 启动失败时 `on_exit` 不一定触发。
- **看门狗**：READY 超时未到 → 杀进程重试（指数退避）；`axlUIWTimerAdd` 里跑 `boomflow_bridge_restart_watcher_cb`。
- **交互入口**：`axlCmdRegister("BoomFlow" 'boomflow_cmd_entry)` 给用户手动恢复用；`boomflow_menu_load` 把工具挂到菜单（可简化）。

### 1.2 内置工具脚本的加载模型（"skill 加载启动"的核心机制）

**不在启动时加载所有工具**。命令表达式自带 load：

```
progn(boomflow_ensure_tool_by_name("auto_via", "auto_via_guard") (auto_via(...)))
或
progn(boomflow_ensure_tool_loaded("D:/.../tools/auto_via.il" "auto_via_guard") (auto_via(...)))
```

`boomflow_ensure_tool_loaded(filePath, guardSym)` 的语义（`boomflow_bridge.il` 约 145–173 行）：

1. 计算文件签名（size + mtime，`boomflow_file_signature`），存到 `boomflow_global->ToolFileSigs`（表，key 为小写归一化路径）。
2. 签名相同 **且** guard 函数已定义 → 直接跳过（**热路径零开销**）。
3. 否则 `load` 该 `.il`（`boomflow_load_skill_quiet` 会把 `function xxx redefined` 噪声吞掉，其余输出保留）。
4. 加载前清掉旧 guard？不——由脚本自身 `unless(boundp('xxx_version))` 做幂等。**新脚本必须自己保证重复 load 幂等**（重定义即为更新，不要依赖先 unload）。

**对移植的含义**：新增一个工具 = 往 `Cadence/allegro/tools/` 放一个 `.il` + 在 Rust 里加一个 `#[tauri::command]` 拼表达式并指定 `tool_file` 名 + 前端加一个 ToolRegistry 条目。三处，无中心注册表需要改。

### 1.3 端到端一次调用（以 `auto_via` 为例）

```
前端按钮
 → invoke('auto_via', {payload})
 → commands/allegro_cmds.rs: 取参数 → 拼 SKILL 调用 auto_via("GND", ...)
 → bridge::execute_allegro_command_on_port(app, port, "auto_via", params, Some("auto_via"), false, timeout)
 → 表达式 = progn(load auto_via.il if needed  (auto_via ...))
 → bridge::allegro_expression_on_port: send_json_line_request(port, {"id","command":expr,"timeout"})
 → Go 服务: 认证 → 若是内部命令(ping/subscribe/reconcile)自行处理，否则 print "REQUEST:<id>:<expr>" 给宿主 stdout
 → SKILL boomflow_bridge_on_stdout 收到 → boomflow_bridge_enqueue（队列上限 64，满了回 QUEUE_FULL）
 → 10ms 定时器 boomflow_bridge_schedule_drain → 在 Allegro UI 线程 evalstring(cmdExpr)
   成功: RESPONSE:<id>:OK:<formatted>；失败: RESPONSE:<id>:ERROR:EVAL_FAILED[:<detail>]
 → SKILL boomflow_bridge_write_ipc 写 stdin；>2048 字节自动按 2KB 分片（兼容 16.6 的 4KB IPC 限制）
 → Go handleStdinLine 拼装完整行（SplitN 4 段）→ 回给 TCP 客户端 {"id","status":"OK","result":...}
 → Rust 解析 result → CommandResult → 前端
```

**为什么必须用 `axlUIWTimerAdd` 排队**：`evalstring` 必须在 Allegro 主线程跑，不能在 stdout 回调里直接 eval（会重入、卡 UI）。这个"**接收线程与执行线程分离 + 队列 + 定时器 drain**"是整条链路最不能省的设计。

### 1.4 与设计状态相关的细节（影响交互体验，建议保留）

- 设计名变化、保存时用 `axlTriggerSet('open / 'save)` 触发；保存/切换会**清掉缓存的 DBID**，否则旧句柄会指向失效对象。
- design 名变化通过 `NOTIFY:designName:<name>` 通知 Go → 更新 discovery 文件 → 广播 `design.changed` 事件。
- 命令超时默认 45s；大命令（如 Capture BOM 300s）单独传。
- 有撤销/重做事务包装和"内部快照"（`boomflow_internal_save_op_id`），属于插件使用，可后置。

---

## 2. 核心链路二：Capture 原理图交互

### 2.1 架构

`capture_bridge.tcl`（2191 行）是**自包含模块化宿主**：

- **Tcl 8.4 兼容层**：Capture 16.6 内嵌 `tcl84.dll`，没有 `lassign` / `dict` → 文件顶部给 `::BoomFlowCapture::lassign`、`::dict` 打补丁；Tcl 8.5/8.6 原生走零开销路径。
- **启动**（`startBridge`）：`open [list | $routerBin --mode capture --port 8330 --instance-id X [--runtime-id R]] r+` 得到管道 → 等待 `READY:<port>`（最多 2500ms、每 50ms 轮询）→ `fileevent $routerPipe readable handleRouterReadable` → 后续请求逐行读、响应逐行写。
- **命令分发**（`dispatchCommand`）：大的 `switch`，如 `getBomData` / 属性 / 重标注 / NC 标注 / 跨页连接 / 库放置 / hover tooltip / `plugin*` 系列。未识别 → `UNKNOWN_COMMAND`。
- **工具模块懒加载**：`tools/*.tcl` 在首次用到时 source，且按 mtime/size 自动热载（`maybeHotReloadCore`）。
- **事件**：Tcl 侧 `EVENT:<topic>:<json>` 写回管道 → Go `parseEventStdinLine` → EventHub → 桌面端。
- **设计上下文**：多个 `.dsn` 打开时由桌面端选择；`capture_command_with_selected_design` 把选中的设计名注入 `params.designName`；Tcl 侧用 `syncNativeContextBaseline` 同步原生选中状态。

### 2.2 桌面端调用

```rust
// Rust 侧只有两层封装，非常薄
capture_command(&app, "getBomData", payload, 300_000)              // 固定端口 8330
capture_command_with_selected_design(&app, "annotate", payload, ..) // 自动注入 currentDesign
```

`send_json_line_request` 与 Allegro 共用（同一套 challenge/HMAC 握手，多带一个 `params` 字段）。

### 2.3 兼容路径说明

脚本里还保留了 Tcl 自身开 TCP 监听（`handleAccept`/`handleClient`）的旧模式，**当前主路径已改为 router 子进程模式**（Tcl 不直接开 socket，只通过管道与 Go 通信）。移植时保留 router 模式即可。

---

## 3. 通讯协议总表（可直接照抄）

| 链路 | 传输 | 帧 | 鉴权 | 超时/上限 |
|---|---|---|---|---|
| Rust ↔ Go（Allegro） | TCP `127.0.0.1:8331–8345`（端口池，短连接）；可选 Named Pipe v2（`\\.\pipe\...` 全双工） | 每行一个 JSON：请求 `{"id","command","params"?:,"timeout"?:,"hmac"}`；响应 `{"id","status","result"}` 或 `{"id","error","message"}` | 连接建立后 server 先发 `{"challenge":"<32hex>"}`，客户端首帧回 `hmac = HMAC_SHA256(KEY, challenge)` 十六进制（KEY 为双方硬编码常量 `boomflow-bridge-hmac-v1-9f3a7c2e8d1b`） | 默认 45s；单行结果上限 64MB |
| Rust ↔ Go（Capture） | TCP `127.0.0.1:8330`（固定） | 同上，请求多 `params` 字段 | 同上 | 由调用方传（BOM 300s） |
| Go ↔ Allegro SKILL | 宿主子进程 stdio（`ipcBeginProcess` 把命令 stdout 回调给 SKILL，SKILL 用 `ipcWriteProcess` 写 stdin） | `REQUEST:<reqId>:<command>`；`RESPONSE:<reqId>:<status>:<result>`（status 形如 `OK:<val>` / `ERROR:EVAL_FAILED[:<msg>]`）；`EVENT:<topic>:<json>`；`PLUGIN:<reqId>:<dropboxHandle>`；`NOTIFY:designName:<name>`；`SHUTDOWN` | 依赖"只能由本进程启子进程"天然的边界 | SKILL 写回 >2KB 用 2048 分片 |
| Go ↔ Capture Tcl | 宿主 `open "\|..."` 管道 | 同上行帧 | 同上 | 响应须单行（Tcl 会剥掉换行） |
| Go → 订阅客户端（事件流） | 同一 TCP/Named Pipe 长连接 | 连接认证后发送 `{"id","command":"subscribe","params":{...}}`（v2 协议），之后推送 `{"event","ts","bridge","port","instanceId","payload"}` 行 | 同连接 | 慢订阅者直接丢帧不阻塞 |
| 多实例发现 | 文件 + 端口扫描 | `%LOCALAPPDATA%\BoomFlow\bridge-sessions\{allegro,capture}-<pid>.json`：`{protocolVersion,authMode,pipeName,tcpPort,bridge,instanceId,pid,installId,runtimeId,exePath,designName,capabilities,createdAtMs}`；另 `BOOMFLOW_DISCOVERY_DIR` 可覆盖 | — | 桌面端缓存 600–700ms，并行 ping 8331–8345 校验 `bridge` 签名 |

**协议要点（照着做就不会翻车）**：

- 握手必须是"**server 先出 challenge、client 首帧带 hmac**"，不是 client 先发。
- `ping` 必须由 Go 服务端直接回（带 `bridge` 标识、instanceId、designName、pid），**绝不下发给 SKILL**——否则 `subscribe` 等内部命令会污染用户会话（events 客户端会先 ping 再 subscribe 来探测 v2 能力）。
- 占位行协议里 `:` 是分隔符；SKILL 侧用 `nindex` 按位置切，**不要用 `parseString`**（会把 `::` 或空段折叠）。
- `RESPONSE` 必须整行以 `\n` 结尾，Go 侧 `SplitN(line, ":", 4)` 解析。
- 响应乱序/串话用 `id` 对账；SKILL 侧同时只处理 1 条（`BridgeProcessing`），其余入队。

---

## 4. 可选保留：用户自定义 SKILL 脚本托管（custom_skill）

这是"让用户把自己的 .il（含原生 axlForm 表单）跑起来"的子系统，Rust 4363 行 + SKILL `skill_host.il` 2053 行。**不属于通讯核心，属于增强能力**。
流程（`custom_skill.rs::custom_skill_launch`）：

1. 导入 `.il` / `.cxt`（可加密）→ 把 `axlForm*` / `axlCmdRegister` 等调用**重写成虚拟表单代理** `boomflow_vf_*`（`REWRITABLE_SKILL_FUNCTIONS` 列表 + `bf_vf_call_unknown` 兜底）。
2. 写入宿主 runtime 目录，经桥在 Allegro 里 `load(skill_host.il)` → `load(hosted.il)`（返回 JSON snapshot 文件）。
3. Allegro 里执行原回调，表单状态变化时导出 JSON；桌面端轮询 snapshot 渲染 React 表单；用户事件回传 `custom_skill_dispatch_event` → 在 Allegro 内调 SKILL 回调；结束时 `custom_skill_cleanup_session` 清理。
4. 依赖 `bf_vf_*` 的版本号 `SKILL_HOST_REQUIRED_VERSION = 7`。

移植建议：**第一版不做**，等骨架稳定后如果要支持"第三方 .il 脚本"再引入；引入成本主要在重写器（正则/AST）和表单 schema 两层，与通讯解耦。

---

## 5. 本地化单机化：保留 / 裁剪 / 删除

### 5.1 必须保留（骨架 5 件套）

| 文件 | 原因 |
|---|---|
| `Native/cadence_bridge_server/*.go`（main/discovery/pipe_windows/pipe_other/decode_acp/dropbox） | 通讯核心：TCP 服务 + 事件总线 + 发现文件 + Named Pipe v2 |
| `Cadence/allegro/boomflow_bridge.il` | Allegro 侧引导、队列、执行、热载、菜单 |
| `Cadence/capture/capture_bridge.tcl` + 选定 `tools/*.tcl` | Capture 侧引导、兼容层、命令分发 |
| Rust：`bridge.rs` `bridge_pipe.rs` `bridge_events.rs` `install.rs` `cadence_runtime.rs` `session_scope.rs` `settings.rs` `models.rs` `error.rs` `util.rs` `commands/bridge_cmds.rs` `commands/allegro_cmds.rs` `commands/capture_cmds.rs` | 客户端、会话发现、部署、命令封装 |
| 前端：`features/boomflow/api/transport.ts` + `api/*-api.ts` + `tools/{definitions,registry,types}.ts` + 壳（App/侧栏/主题） | 工具注册表与调用层 |

### 5.2 建议裁剪（非核心产品功能，按需留）

- Rust：`resource_update.rs`(3973)、`telemetry.rs`(383)、`lcsc/`、`external_search.rs`(763)、`footprint_hub.rs`(8482)、`auto_refdes.rs`(9924)、`quick_export.rs`(6704)、`route_copy.rs`(3395)、`layer_view.rs`(3648)、`capture_tooltip.rs`(2731)、`capture_hotkey.rs`(1008)、`edge_hide.rs`(2023)、`env_shortcut.rs`(2864)、`silk/`、`sch_diff/`、`stackup/`、`dc_ir/`、`design_qa.rs`、`ibom.rs`、`edif.rs` 等。
- 前端：对应的 37 个 views（`library-creator` `footprint-hub` `ibom` `pcb-diff` `custom-skill-view` 等）与 i18n/主题脚本可逐步剥离。
- `Cadence/allegro/tools/` 里先留 `bf_sdk.il` / `bf_ir_applier.il`（被主桥引用的 SDK，可选），其余 25 个工具脚本用到哪个搬哪个。
- `Native/boomflow_mcp_proxy`（749 行）——给外部 AI 客户端用的 MCP 代理；不需要可删。

### 5.3 必须删除（纯网络/云端/市场）

| 模块 | 位置 | 为什么删 |
|---|---|---|
| 双源 OTA 更新 | `resource_update.rs`、`scripts/publish-tauri-ota.cjs`、`tauri-plugin-updater`、`tauri.conf.json` 的 updater 配置、CSP 里的 `ota.flow.boooom.cn` / github 域名 | 联网自更新 |
| 遥测 | `telemetry.rs` | 上报 |
| 立创商城一键建库 | `lcsc/`、`commands/lcsc_cmds.rs`、`views/library-creator`、CSP 里的 `alimg.szlcsc.com` 等 | 外网抓取下载 |
| 插件市场目录/安装 | `extension_runtime/{catalog,marketplace,net_proxy}.rs`、`plugins-catalog/`、`packages/`、`bfplugin://` 协议（若不保留插件 UI） | 联网市场 |
| 外部搜索 | `external_search.rs` | 外网 |
| 社区二维码 | `community-qr.ts` | 外链 |
| `docs` 发布脚本 | `dogecloud-s3.cjs`、`generate-github-latest-json.cjs` | 发布基础设施 |

> ⚠️ **别误删**：`extension_runtime/dropbox.rs`、`bridge_pipe.rs`、`handleReconcile` 属于"插件形通讯通道"，与通讯核心耦合；砍市场时保留 `PLUGIN:` 帧通道和 Named Pipe v2 客户端，否则 `bridge_pipe.rs` 的 v2 发现/订阅会断。

### 5.4 需要改的"本地化"小项

- `tauri.conf.json` 的 CSP：删掉第三方域名，只留 `'self' ipc: http://ipc.localhost http://127.0.0.1:* http://localhost:*`（若保留插件 WebUI 再加 `bfplugin:`）。
- 去掉 `tauri-plugin-updater` 初始化与 `beforeBuild` 的签名/OTA 步骤，打包目标只留 `nsis`（或调试用 `--no-bundle`）。
- `BRIDGE_HMAC_KEY`：现在是 Go 与 Rust 两侧硬编码同一个常量。单机可接受，但更稳妥的做法是安装时随机生成写到本机配置/数据目录。**若改，必须保持 Go 与 Rust 同源**。
- `defaultDiscoveryDir()`：`os.UserCacheDir()/BoomFlow/bridge-sessions`（Windows = `%LOCALAPPDATA%\BoomFlow\bridge-sessions`）。新应用要么沿用、要么两边一起改。

---

## 6. 推荐的目标工程结构

```text
boomflow_local/
├─ app/                          # Tauri v2 工程
│  ├─ src/                       # React 19 + Vite + shadcn/ui
│  │  ├─ features/boomflow/{api,tools,views,layout}
│  │  └─ components/ui
│  └─ src-tauri/
│     ├─ Cargo.toml
│     ├─ tauri.conf.json         # 仅 nsis；CSP 收紧；无 updater
│     └─ src/
│        ├─ main.rs / lib.rs
│        ├─ bridge.rs / bridge_pipe.rs / bridge_events.rs
│        ├─ install.rs / cadence_runtime.rs / session_scope.rs
│        ├─ settings.rs / models.rs / error.rs / util.rs
│        └─ commands/{bridge,allegro,capture,system}_cmds.rs
├─ bridge/                       # Go 桥接服务（原 Native/cadence_bridge_server）
│  ├─ go.mod
│  └─ main.go discovery.go pipe_windows.go pipe_other.go decode_acp_*.go dropbox.go
├─ cadence/
│  ├─ allegro/{boomflow_bridge.il, tools/*.il}
│  └─ capture/{capture_bridge.tcl, tools/*.tcl}
├─ scripts/build-bridge.cjs      # 编译 Go → resources/Cadence/boomflow_bridge_server.exe
└─ README.md
```

**关于 `--runtime-id` / `cadence_runtime.rs`**：原项目用"版本化 runtime 目录 + `current.txt` 指针"实现"升级不打断已开的 EDA 会话"（旧会话仍指向旧目录，新会话读新指针）。本地单机第一版可以放弃，固定 `cadence/` 目录；等要支持升级热切换时再引入——但**通讯层要先按 `exePath`/`runtimeId` 字段设计**，否则后期加要改协议和 discovery 记录。

---

## 7. 分阶段实施路线（建议）

| 阶段 | 目标 | 关键动作 | 验收标准 |
|---|---|---|---|
| **M0** 单链路跑通 | 证明协议通 | 1) 拷 `bridge/` + `allegro/boomflow_bridge.il`；2) `go build` 出 exe；3) 手工在 Allegro 里 `skill load(".../boomflow_bridge.il")`；4) 写一个最小 Rust/命令行客户端：TCP 连 8331 → 收 challenge → 回 hmac → 发 `ping` → 再发 `axlVersion()` | 两跳都返回正确 JSON；Allegro 控制台看到 `READY:<port>` |
| **M1** 部署钩子 + Capture | 免手工 load | 1) 移植 `install.rs` 的 ilinit / autoload 写入（含编码探测/幂等/保留第三方行）；2) 加"桥状态"探测（`probe_allegro_sessions` / `probe_capture_bridge`）；3) 接 `capture_bridge.tcl`，测 `getBomData` 或一个轻量命令 | 重启 Allegro/Capture 后自动连上；UI 显示"已连接" |
| **M2** 工具层 | 有实际功能 | 选 2–3 个轻量工具：Allegro 侧（如 `layer_view` 或 `color_preset`）+ Capture 侧（如 `reannotate`）；依次加 tool `.il`/`.tcl`、Rust command、前端 ToolRegistry 条目与视图 | 三个工具从 UI 点击可跑通，重复调用不重载脚本 |
| **M3** 本地化裁剪 + 打包 | 可分发单机版 | 删 5.3 清单；CSP 收紧；去 updater；打包 NSIS 或便携包；首次启动引导部署；设置页只留本地项 | 断网环境可完整安装、部署、使用 |
| **M4** 增强（可选） | 产品化 | 事件流订阅（`subscribe`）、多实例切换、热重载提示、`custom_skill` 托管、插件通道 | 按需 |

**关键提醒**：M0/M1 不要碰插件运行时、MCP、市场——它们是独立分支；先让"一进一出"闭环稳，再横向铺工具。

---

## 8. 坑与对策（按踩坑概率排序）

1. **路径与编码**
   - SKILL 路径要 `axlOSSlash()` 归一化成 `/`；Windows 路径含空格/中文时用 `to_skill_path_literal` 做转义；`.il` 可能是 GBK/ANSI，也可能 UTF-16 BOM；改写 ilinit 必须探测编码并保留原编码（见 `install.rs` 的 `IlinitEncoding`）。
   - Capture Tcl 固定读写 UTF-8（`fconfigure ... -encoding utf-8 -translation lf`）；Tcl 8.4 没有 `dict`/`lassign`，兼容层别丢。
2. **SKILL 必须在 UI 线程执行**：别在 stdout 回调里直接 `evalstring`；用"入队 + `axlUIWTimerAdd` drain"（原项目 10ms）。也别在 `evalstring` 期间调会重入 UI 的 API。
3. **stdout 缓冲**：`ipcBeginProcess` 回调可能给半行/多行，必须缓冲按 `\n` 切（`BridgeStdoutBuf`）。
4. **Allegro 16.6 的 IPC 4KB 限制**：SKILL 写回要分片（原项目 2048 字节/片）；Go 侧按行拼装即可，不要假设一次读到整帧。
5. **启动失败检测**：`ipcBeginProcess` 失败走 stderr 关键词而非 on_exit；README 里的"连接超时"文案匹配不能丢，否则看门狗不重试。
6. **端口与多实例**：Allegro 端口池 8331–8345（`BOOMFLOW_TCP_PORT_START/END` 可覆盖）；单开一个实例时也按池分配；Capture 固定 8330。桌面端扫描要设短超时（180–250ms）并并行，否则端口多时 UI 卡顿；扫描结果缓存 600–700ms。
7. **同名设计多会话**：选"活动 Allegro"不能只看端口，原项目按 "settings 里选定端口 + 设计扩展名（.brd 优先于 .dra）" 排序；建议保留。
8. **保存/切设计导致 DBID 失效**：`open`/`save` 触发器里置空缓存，否则后续命令用旧句柄会报错或改错对象。
9. **设计名**：`designName` 可能是 `unnamed.brd`，要做空值/占位过滤；`NOTIFY:designName` 仅在变化时广播。
10. **单实例与僵尸进程**：Tauri 单实例锁；退出顺序 = 隐藏窗口 → 摘托盘 → 卸键盘钩子 → 释放单实例锁 → 再退进程；否则重启打不开；`bridge_server` 跟着宿主，桌面端退出不会留僵尸。
11. **杀软/企业加密**：子进程 `exec` 与 %TEMP% 写文件可能被拦截；临时目录优先用户 AppData 下的固定路径；避免在 program files 下写。
12. **协议"不要发明"**：保持 `REQUEST:/RESPONSE:/EVENT:` 和 JSON-lines 原样，四方（Rust/Go/SKILL/Tcl）改动面最小；`PLUGIN:` 与 `subscribe` 是 v2 特性，第一版可以不实现，但 **`ping` 的签名校验必须做**，否则扫到别的服务会误判。

---

## 9. 起步 checklist（拿到就能开工）

- [ ] 新建 `boomflow_local/`，目录按第 6 节建
- [ ] 整拷 `Native/cadence_bridge_server/` → `bridge/`，`go build -o ../resources/Cadence/boomflow_bridge_server.exe .` 跑通（Go 1.21+）
- [ ] 整拷 `Cadence/allegro/boomflow_bridge.il` → `cadence/allegro/`
- [ ] 拷贝 `Cadence/capture/capture_bridge.tcl` → `cadence/capture/`
- [ ] 新建 Tauri v2 工程（`npm create tauri-app` 或手动），拷入 `bridge.rs`（先只保留 `send_json_line_request` + `allegro_expression` 一条路径）、`error.rs`、`util.rs`
- [ ] 写一个临时 Rust 命令 `bridge_ping()`：连 8331 → 按第 3 节握手 → 发 `ping`，打印 JSON
- [ ] 手工在 Allegro 里 `skill load(".../boomflow_bridge.il")`，确认控制台 `READY:<port>`，再调 `bridge_ping()` 验收
- [ ] 再发 `axlVersion()` 验收第二条命令
- [ ] 补 `install.rs` 的 ilinit/autoload 写入（或先手写一行 `load(...)` 到 `allegro.ilinit` 验证闭环）
- [ ] 确认 `%LOCALAPPDATA%\BoomFlow\bridge-sessions\allegro-*.json` 生成且内容符合 discovery 结构

---

## 附：文件复用矩阵（相对参考项目路径）

| 路径 | 处理 |
|---|---|
| `Native/cadence_bridge_server/main.go` `discovery.go` `pipe_windows.go` `pipe_other.go` `decode_acp_*.go` `dropbox.go` `go.mod` | 直接拷 |
| `Native/cadence_bridge_server/*_test.go` | 建议带上（协议回归测试，改协议时有底） |
| `Cadence/allegro/boomflow_bridge.il` | 直接拷（内含旧 Node 回退分支，可保留可删） |
| `Cadence/allegro/tools/bf_sdk.il` `bf_ir_applier.il` | 主桥引用，建议保留 |
| `Cadence/allegro/tools/<其它>.il` | 用哪个拷哪个 |
| `Cadence/capture/capture_bridge.tcl` | 直接拷 |
| `Cadence/capture/tools/<业务>.tcl` | 用哪个拷哪个 |
| `Frontend/src-tauri/src/bridge.rs` | 拷后裁剪掉业务无关闭包（保留 `send_json_line_request` / `allegro_expression*` / `capture_command*` / 探测 / `to_skill_*`） |
| `Frontend/src-tauri/src/bridge_pipe.rs` `bridge_events.rs` | 先拷，M4 再用 |
| `Frontend/src-tauri/src/install.rs` | 拷后删掉 lcsc/OTA 相关，保留 ilinit/autoload 部署与卸载清理 |
| `Frontend/src-tauri/src/cadence_runtime.rs` `session_scope.rs` `settings.rs` `models.rs` `error.rs` `util.rs` | 拷后删减 |
| `Frontend/src-tauri/src/commands/bridge_cmds.rs` `allegro_cmds.rs` `capture_cmds.rs` | 拷后按需留 command |
| `Frontend/src/features/boomflow/api/transport.ts` `api/*.ts` `tools/*` | 拷后删到只剩 lib 与 3–5 个 tool |
| `Frontend/src-tauri/src/extension_runtime/` | 不拷（除 `dropbox.rs`/`bridge_pipe` 相关如需要） |
| `Native/boomflow_mcp_proxy/` `skills/` `plugins-catalog/` `packages/` | 不拷 |
