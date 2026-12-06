// Naive UI 2.45 无障碍缺陷的应用侧最小补丁（不改库、不改设计令牌、视觉零改动）。
// NCard（NModal preset="card"）头部两层 div 硬编码 role="heading" 却不带 aria-level，
// 触发 axe aria-required-attr(critical)。库未暴露修正入口，故在模态进场后补 aria-level。
// 参见 modern-web-guidance accessibility（标题层级语义）。

/** 给卡片头部 role="heading" 元素补 aria-level（缺省 2，页面 h1 之下的模态标题）。 */
export function fixCardHeadingLevel(root: ParentNode = document): void {
  root
    .querySelectorAll<HTMLElement>('.n-card-header[role="heading"], .n-card-header__main[role="heading"]')
    .forEach((el) => {
      if (!el.getAttribute("aria-level")) el.setAttribute("aria-level", "2");
    });
}
