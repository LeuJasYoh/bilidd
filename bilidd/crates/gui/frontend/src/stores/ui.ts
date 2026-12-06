// 全局交互状态：当前视图（页面常驻只切显隐）、登录模态、遮罩冻结源。
// 冻结行序（D2/Argus holdOrderOnHover）：指针在表内 或 任一对话框/下拉菜单打开 → 冻结。
// 「指针在菜单/对话框不算离开」由 overlays 集合表达（leave_watch 语义）。
import { computed, reactive, ref } from "vue";

export type ViewId = "download" | "tasks" | "settings";

const url = new URLSearchParams(window.location.search);
const urlView = url.get("view");

export const currentView = ref<ViewId>(
  urlView === "tasks" || urlView === "settings" ? urlView : "download",
);

export function navigate(v: ViewId): void {
  currentView.value = v;
}

/** 登录模态开关（账号胶囊触发；?login=1 供截图）。匿名可用，不设门禁。 */
export const loginOpen = ref(url.get("login") === "1");

const overlaySet = reactive(new Set<string>());

/** 登记/注销一个遮罩层（模态、下拉、弹出菜单）。key 需全局唯一。 */
export function setOverlay(key: string, open: boolean): void {
  if (open) overlaySet.add(key);
  else overlaySet.delete(key);
}

export const overlayActive = computed(() => overlaySet.size > 0);

/** 当前打开中的遮罩层键（测试桥 inspect.menu 用；顺序无意义）。 */
export function overlayKeys(): string[] {
  return [...overlaySet];
}
