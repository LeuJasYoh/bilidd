// 账号状态（纯夹具）：登录成功→演示用户（大会员），退出→清空。
// 真实项目走 login_status/login_qr_*/login_cookie IPC（G4 接入）。
import { reactive } from "vue";
import { pushToast } from "./toast";

export interface Account {
  loggedIn: boolean;
  uname: string;
  mid: number;
  vip: boolean;
}

export const account = reactive<Account>({ loggedIn: false, uname: "", mid: 0, vip: false });

export function loginSuccess(): void {
  account.loggedIn = true;
  account.uname = "演示用户";
  account.mid = 23500;
  account.vip = true;
  pushToast("success", "登录成功", `欢迎回来，${account.uname}（大会员）`);
}

export function logout(): void {
  account.loggedIn = false;
  account.uname = "";
  account.mid = 0;
  account.vip = false;
  pushToast("info", "已退出登录", "演示凭证已清除");
}
