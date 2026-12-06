# bilidd GUI 验收报告（P4，2026-12-06，lead）

> 范围：Tauri 2 + Vue 3 + TS + Naive UI GUI（G1 脚手架→G2 ui-logic→G3 后端 bridge→G3b/G3c 选流偏好→G4 前端真 IPC→G4b 补全→G5a 验收基建→G5b a11y+真实验收）。
> 内核 driver 复用 M3（906 测试基线），GUI 只做事件订阅+命令调用。设计见 [GUI设计.md](GUI设计.md)，四份参考考察见 design/research/。
> 结论：**GUI v1 功能与界面验收通过**——真后端全链路（登录恢复→真解析→真下载→ffmpeg 合并→交付）实测成功，界面自动化像素自比 0 差，axe critical/serious 清零，不打扰桌面。

## 1. 测试基线
- cargo test --workspace **1083 全绿**（M3 906 + ui-logic 73 + gui 85→104 含 test-bridge + 各阶段新增）；gui --features test-bridge 104 绿；默认 cargo check -p gui 过（**release 不含 wdio/测试桥**）。
- 前端 pnpm build（vue-tsc --noEmit + vite）exit 0；code-split 主包 774KB→index 101.6KB + vendor 182.3 + naive 482.6 + tauri 18.7（仅桌面）+ demo 25.9（仅浏览器）。
- gen-theme --check / i18n-check / verify --run 均 PASS。

## 2. 界面自动化验收（G5a，Argus 做法适配 Tauri）
- 栈：WebdriverIO + @wdio/tauri-service embedded（tauri-plugin-wdio-webdriver 仅 test-bridge feature）；scripts/ui-run.mjs 步骤执行器 + compare-shots.mjs（零依赖 PNG zlib 解码逐像素）+ verify.mjs 改动映射 + i18n-check + known-failures。
- 隔离：单实例命名互斥体（--test 禁）、WebView2 data_directory 隔离（实测 220 文件在测试目录，真实 APPDATA 未创建）、窗口 HWND_BOTTOM+SWP_NOACTIVATE+WS_EX_NOACTIVATE（不隐藏避免 WebView2 暂停渲染）、前台监视（违规作废，实测 violations=0）、exe 复制到输出目录运行结束清理。
- test bridge __BILIDD_TEST__（page/theme/motion/data/pref/inspect/settle/pump/announce）；settle=fonts.ready+2rAF+无在途 invoke+动画空（实测 unsettled=0）。
- **3 步骤文件全 PASS**：tasks-page（21 expect）/download-page（17）/settings-login（16），共 54 expect；**13 张截图自比 diffPixels=0/maxChannelDiff=0**（tolerance 0，物理 1280×960=1024×768×125%DPI）；wdio 冒烟 2 passing。
- 截图：target/ui-verify/final-{tasks,download,settings}/shots/。

## 3. 可访问性（G5b-a11y，axe-core gate=true）
- 修复前：settings critical aria-required-attr 2 + button-name 4、serious contrast 20 + name-mismatch 1；tasks serious contrast 28 + name-mismatch 1。
- 修复后：**三步骤 violations=[] 全清零**（settings passes45/tasks passes50/download 预览+批量两态 0）。
- 手法（组件层，不动 theme.json）：NInputNumber 步进图标按钮插槽+visually-hidden 取名；Naive NModal card heading 缺 aria-level（库缺陷）after-enter 补丁；导航/账号内容取名（CSS order 保视觉）；次要文字 ink-3→ink-2、强调/状态文字 color-mix 向 ink 压暗文本安全色（图形/进度/图标仍原 B站蓝，观感不变）。
- 证据：target/ui-verify/a11y-verify-{settings,tasks,download}/results.json。

## 4. 真实后端功能验收（G5b，lead 受控低频 E2E）
- 方式：scripts/ui-run.mjs dlcli/gui-real-steps.json **--live**（真 DriverBackend 非夹具），隔离数据根 dlcli/gui-real-data（e2e-data 凭证副本，账号端粒酶劫 mid 670463432），窗口隔离不扰桌面。
- **11 expect 全过，exitCode 0，failures 0，foreground violations 0**：
  | 项 | 结果 | 证据 |
  | --- | --- | --- |
  | 登录态恢复 | logged_in=true uname=端粒酶劫 mid=670463432 | login_status 真凭证 |
  | 真解析预览 | 标题《我乘着风飞过来》素不相识的网友一人一句、files=2、无错误 | resolve_preview BV1Mr1ezGEva |
  | 真下载入队 | task_id=2557601f… qn16 quality360P | download_start 经 IPC |
  | 真下载+ffmpeg合并 | status=Completed、downloaded_text=8.0MiB、交付路径有值 | tasks_list completed |
  | 交付文件 | **8,481,929 字节 mp4**（与 M3-4 CLI 烟测同视频同档字节一致） | dlcli/gui-real-out/ |
  | 真列表解析 | 象棋收藏夹 total=11 items=11 supported=11 | resolve_list（GUI 批量列表路径） |
- 风控：全程无 -352/-412；API 经 net 门禁；低频（≈1 视频下载+1 列表解析）。
- 截图：target/ui-verify/gui-real/shots/{real-download-preview,real-tasks-completed,real-list-resolved}.png。
- 批量下载真链路已由 M3-4 验收（音乐收藏夹 60 条，暂停/恢复/杀进程续传/跳过/无风控）；GUI 批量经同一 download_many，列表解析真路径已证。

## 5. 提交链（main，无远端）
…→894cf5f(G1脚手架)→f33f625(G2 ui-logic)→17a96e8(G3后端)→90f5bc8(G3b偏好)→691f1a6(G3c接线)→0eac5fa(G4前端真IPC)→dfc3440(G4b补全)→0fb4d94(G5a验收基建)→c56a371(G5b a11y)→本报告提交。

## 6. 已知限制 / backlog（v1 接受，后置）
- 控制进程级全局（pause 一个=暂停全部，UI 明示）；逐任务独立控制需 engine 扩展。
- 批量逐行画质覆盖后端未支持→禁用+提示，全局偏好生效；逐行需 download_many per-item pref。
- 设置落盘重启生效（输出目录经 opts 即时）；主题/动画 prefs 持久化后置（现 localStorage）。
- TaskRow.path 进程内缓存，重启后历史完成任务 path=None（打开文件禁用，提示打开目录）；落 store 后置。
- logout 活 jar 仅空值覆盖（reqwest Jar 无删除 API），持久化凭证已清。
- 登录视图无 vip/头像（NavInfo 未提供）；分P 列表 resolve_preview.pages 恒空。
- settings Esc 关模态既有小瑕疵（a11y 轮发现，非 a11y 范畴）。
- mux relative_output_dir 真实 ffmpeg 测试高负载偶发 flake（既有，重跑绿）→ P0-4 排查。
- 稍后再看 toview 服务端单次 20 上限不翻页 → backlog。
- 命名预览批量以首勾选条目渲染；像素对照跨机器需固定 WebView2 runtime+DPI 或 tolerance。

## 7. 结论
GUI v1（下载/任务/设置/登录四屏 + 图标轨 + 自绘标题栏 + 浅深主题 + 冻结行序 + 批量清单 + 真 QR 登录 + 手选画质 + 命名真预览 + 打开文件/退出登录）功能与界面验收通过，真后端全链路实测成功，a11y 达标，不打扰桌面。可进入 P3 发行打包（ffmpeg 内置安装选项需求已记录）。
