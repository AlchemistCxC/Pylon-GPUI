# #761 第二轮显示与渲染性能

## 元信息

Codex，2026-11-30，分支 `codex/perf-round-two`，基线 `2f781379`。本件处理聊天渲染器的流式 Markdown、虚拟消息列表、公式缓存与工作台销毁时的缓存所有权。

## 改前与改后

| 生产入口及相同输入 | 基线 | 候选 |
| --- | ---: | ---: |
| 真正挂载的 `MarkdownContent`，300 个已提交段落（28,090 UTF-16 单元，含 CRLF/非 BMP 字符）后给尾段发布 120 次。记录发布期间进入 WASM 块切分器的 UTF-16 单元 | 3,378,180 | 7,380（下降 99.78%） |
| WebView2 中挂载生产构建的同一组件和真实 WASM，向上述尾段同步发布 120 次，计时中位（每版 9 次） | 46.0 ms | 6.4 ms（下降 86.1%） |
| 真正挂载的 `PlainMessageList`，3,000 行强制虚拟化，60 次只修改最后一行。统计前面不变行键的 getter 调用 | 898,920 | 0 |
| 同一列表保留相邻行，移除首行，再以相同 key 和索引插入新正文 | DOM 仍显示已移除的 `before 0` | DOM 显示 `after 0` |
| 通过 `renderMathMarkup` 渲染 500 条公式，输入与输出共 5,410,780 UTF-16 单元。Node 显式 GC 后，新增 V8 使用中堆字节 | 5,478,936 B | 276,768 B（下降 94.95%） |
| Pylon 隔离 WebView2，500 条相同公式逐条真实插入 DOM、移除节点并强制 GC，三轮渲染器 JS 堆增量中位 | 5,441,908 B | 362,588 B（下降 93.34%） |
| 96,000 UTF-16 单元的尾段解析在关闭前入队、关闭后完成。统计进程级 graft 基座 | 1 条，96,000 单元 | 0 条，0 单元；调用方仍收到完整模型 |
| 前后工作台各解析 1,100,000 字符，关闭前一实例后检查后一实例的同步模型 | 缓存未命中 | 命中同一模型对象 |

流式和列表计数是在 jsdom 中挂实际 Solid 组件取得。计时含同步发布与派生，本机单次列表 83.8 → 5.5 ms，单次流式 62.7 → 38.2 ms；结构计数用作验收。列表每次仍需比对不可变输入项的引用。公式读数是同一 Node 进程形态的堆增量；整机 RSS、WebView2 进程树以及实际字符集会有不同数值。

## WebView2 实机复验

专用便携 Pylon 通过独立数据目录、CDP 端口启动，首次目标 `http://tauri.localhost/`，原生 `invoke` 为 function，WebView2 引擎为 `Edg/158.0.4370.45`。两个 checkout 的生产 `mathMarkup.ts` 和各自锁定的 Temml 直接打包，在该实例的空白页逐轮重载，按基线、候选、候选、基线、基线、候选顺序交错测试。每轮预热 15 个公式并强制 GC 三次，渲染 500 个公式到真实 DOM，移除节点，再强制 GC 三次。记录 `Runtime.getHeapUsage().usedSize` 的净增加。

基线三次增量分别为 5,508,716、5,441,908、5,441,908 B；候选为 363,620、362,588、361,644 B。中位相差 5,079,320 B。六轮共取得相同的生成结果哈希 2,679,599,861，每轮最终公式实测 65 个 MathML 分数节点，清理后文档剩余数学节点 0，运行时异常 0。该读数覆盖渲染器 JS 堆与真实 MathML 插入路径；整机进程工作集另行采样。

同一 WebView2 实例还运行了两版 Vite 生产构建的 `MarkdownContent.solid.tsx`、Solid 浏览器运行时及实际 WASM。使用独占的本机 HTTP 空白文档加载模块，挂载 300 个已完成段落和一个尾段，再给尾段同步发布 120 次。用 `performance.now()` 统计发布和同步 DOM 更新，排除挂载、模块加载与初始化。交错顺序同上，每轮先完整预热一次，随后测三次。基线九次范围 42.2–70.1 ms、中位 46.0 ms；候选 4.2–9.3 ms、中位 6.4 ms。每次均为 301 个正文节点，首节点 DOM 身份不变、尾段追加内容完整。测量没有模拟 provider 网络节奏，墙钟时间不包含后续绘制。

## 改动与复现

- `MarkdownContent.solid.tsx` 仅复用 WASM 已确认的完整空行边界。先验证本次文本是后继，再从上一次已提交边界开始扫描；文本回退或替换时从头扫描。行数不变时直接更新尾行的 signal。测试保留了稳定行 DOM 身份、容器、围栏、光标和结算动画的原断言。
- `PlainMessageList.solid.tsx` 复用同序未变行及其高度表，只更新变化行和字符总数。重排、插入、删除与进入虚拟化仍核对结构；按窗口持有单元格，回滚时可以复用已经测过的行高。按不可变输入对象弱缓存字符数。`rowHeightTable.ts` 给估算回调提供实际行号，结构变化时可以直接读取同位置的输入。
- `mathMarkup.ts` 延续 1,024 条 FIFO 上限，另按源键与生成 MathML 总长合计设置 524,288 UTF-16 单元预算；单条超过预算时返回完整结果，保留现有缓存。失败结果仍可缓存。重复访问已逐出的旧公式会重新渲染。
- `markdownRenderModel.ts` 清除已结算模型时同步归还字符额度。整表清除后，在途尾段可以返回给原调用方，只有同一代缓存允许写入下一次增量拼接的基座。
- 运行 `PYLON_DISPLAY_PERF=1` 环境下的 `bun run test streamingStablePrefix issue243.virtualization` 可读取流式扫描量和历史 key 读取次数。公式堆测量使用 Node `--expose-gc`；先以 15 个不同前缀预热，每个公式含 65 个以加号连接的分式 `\frac{x_{i}}{1+y^2}`，再以 500 个独立前缀渲染同形表达式。读取生成 MathML 的最后一个字符使字符串实化，前后各做四轮 GC，比较 `process.memoryUsage().heapUsed`。两侧输出长度及末字符校验和（31,000）相同。
- 定向执行 `bun run test src/renderers/solid-workbench/chat/__tests__ src/renderers/solid-workbench/__tests__/mountSolidWorkbench.solid.test.tsx`，38 文件、479 用例通过。`bun run check:types` 退出 0。回归在 `streamingStablePrefix.solid.test.tsx`、`issue243.virtualization.solid.test.tsx`、`issue267.mathCache.test.ts`、`issue204.graftBaseBudget.test.ts`。同一份新增回归在基线实测触发了重复扫描、旧行内容、幽灵预算与跨代基座等问题。
