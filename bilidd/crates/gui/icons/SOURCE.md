# 图标来源与商标声明

- **采用源（PC 网页版）**：哔哩哔哩 PC 官网首页 <link rel="shortcut icon"> 指向的
  https://i0.hdslb.com/bfs/static/jinkela/long/images/favicon.ico （蓝色小电视），
  2026-12-06 应用户要求抓取；原样存档 source-bilibili-pc.ico，最大帧 32px
  解出为 source-bilibili-pc-master.png。官方 PC favicon 仅 32px，
  更大尺寸（48–1024）由 LANCZOS 放大生成（scripts/gen-icons.py）。
- 曾试移动端 apple-touch-icon（512.png 粉底带字 App 图标），用户嫌丑弃用，源已删除。
- 生成物：icons/ 全部 PNG 按既有文件名/尺寸重绘；icon.ico（16–256 七帧）、
  icon.icns；frontend/public/brand.png（64px）兼作浏览器 favicon 与标题栏品牌图。
- 重生成：python scripts/gen-icons.py（需 Pillow；workspace 自带 Python 含）。
  注意 tauri-build 不监听图标文件变化：改图标后需 cargo clean -p gui 重编才进 exe 资源。
- **商标归属**：小电视图形与「哔哩哔哩」名称的商标权归哔哩哔哩所有。
  本仓库为个人学习/自用工具，图标仅作非官方标识使用；**P3 发行物必须**在 README
  免责声明与 notices 中声明「非哔哩哔哩官方产品、图标商标归原权利人」，
  且不得用于暗示官方授权的商业分发。若将来公开发布引起商标顾虑，换自绘标识。
