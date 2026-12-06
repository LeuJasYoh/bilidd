// 本地日期时间渲染（设计 §2 明确分工：ui-logic 只给 unix 时间戳，
// 本地时区/格式化交前端 Intl.DateTimeFormat——这是前端职责，不是业务语义）。

const clockFmt = new Intl.DateTimeFormat("zh-CN", { hour: "2-digit", minute: "2-digit", hour12: false });
const dateFmt = new Intl.DateTimeFormat("zh-CN", { year: "numeric", month: "2-digit", day: "2-digit" });

/** unix 秒 → 本地 HH:mm（完成时间副文案）。 */
export function clockFromUnix(seconds: number): string {
  return clockFmt.format(seconds * 1000);
}

/** unix 秒 → 本地 YYYY/MM/DD（创建时间提示）。 */
export function dateFromUnix(seconds: number): string {
  return dateFmt.format(seconds * 1000);
}
