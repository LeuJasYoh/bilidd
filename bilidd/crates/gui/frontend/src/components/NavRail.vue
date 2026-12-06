<script setup lang="ts">
// 左侧图标轨（56–64px，stanzhai/BiliDesk 实证）：图标 + 10.5px 文字；
// 任务项带运行数徽标；底部账号胶囊（未登录→登录模态；已登录→账号弹出菜单）。
// 导航语义：nav + a[aria-current=page]（不用 tabs，Web#1）。窄窗收纯图标（CSS）。
import { NButton, NPopover, NTag } from "naive-ui";
import Icon from "./Icon.vue";
import { account, logout } from "../stores/account";
import { activeCount } from "../stores/tasks";
import { currentView, loginOpen, navigate, setOverlay, type ViewId } from "../stores/ui";

const items: { id: ViewId; label: string; icon: string }[] = [
  { id: "download", label: "下载", icon: "download" },
  { id: "tasks", label: "任务", icon: "tasks" },
  { id: "settings", label: "设置", icon: "settings" },
];

function linkLabel(id: ViewId, label: string): string {
  if (id === "tasks" && activeCount.value > 0) return `任务，${activeCount.value} 个运行中`;
  return label;
}
</script>

<template>
  <nav class="rail" aria-label="主导航">
    <ul class="rail-list">
      <li v-for="it in items" :key="it.id">
        <a
          class="rail-link"
          :href="'#' + it.id"
          :aria-current="it.id === currentView ? 'page' : undefined"
          :aria-label="linkLabel(it.id, it.label)"
          @click.prevent="navigate(it.id)"
        >
          <span class="rail-icon">
            <Icon :name="it.icon" :size="20" />
            <span v-if="it.id === 'tasks' && activeCount > 0" class="rail-badge tabular" aria-hidden="true">{{ activeCount }}</span>
          </span>
          <span class="rail-label">{{ it.label }}</span>
        </a>
      </li>
    </ul>

    <div class="rail-account">
      <NPopover
        v-if="account.loggedIn"
        trigger="click"
        placement="right-end"
        :show-arrow="false"
        @update:show="(v: boolean) => setOverlay('account', v)"
      >
        <template #trigger>
          <button type="button" class="account-btn" :aria-label="`账号：${account.uname}，点击打开账号菜单`">
            <span class="avatar avatar--on">
              {{ account.uname.slice(0, 1) }}
              <span v-if="account.vip" class="vip-dot" title="大会员"><Icon name="crown" :size="9" /></span>
            </span>
            <span class="account-name">{{ account.uname }}</span>
          </button>
        </template>
        <div class="account-pop">
          <p class="account-pop-name">
            {{ account.uname }}
            <NTag v-if="account.vip" size="small" :bordered="false" class="vip-tag">大会员</NTag>
          </p>
          <p class="account-pop-mid tabular">UID {{ account.mid }}</p>
          <NButton size="small" quaternary block @click="logout">
            <template #icon><Icon name="logout" :size="14" /></template>
            退出登录
          </NButton>
        </div>
      </NPopover>
      <button v-else type="button" class="account-btn" aria-label="未登录，点击登录" @click="loginOpen = true">
        <span class="avatar avatar--off"><Icon name="user" :size="16" /></span>
        <span class="account-name">未登录</span>
      </button>
    </div>
  </nav>
</template>

<style scoped>
.rail {
  display: flex;
  flex-direction: column;
  flex: none;
  width: 64px;
  padding: 8px 6px;
  background: var(--window-bg);
  border-right: 1px solid var(--stroke);
}

.rail-list {
  display: grid;
  gap: 4px;
  margin: 0;
  padding: 0;
  list-style: none;
}

.rail-link {
  position: relative;
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 3px;
  padding: 8px 2px 6px;
  border-radius: 8px;
  color: var(--ink-2);
  text-decoration: none;
  transition:
    background-color var(--motion-t-med) var(--motion-ease-out),
    color var(--motion-t-med) var(--motion-ease-out);
}

.rail-link:hover {
  background: var(--hover);
  color: var(--ink);
}

.rail-link[aria-current="page"] {
  background: var(--control);
  color: var(--accent);
  box-shadow: inset 0 0 0 1px var(--stroke);
}

/* Fluent 式选中指示条：左缘 3px accent 圆角条。 */
.rail-link[aria-current="page"]::before {
  content: "";
  position: absolute;
  left: -6px;
  top: 50%;
  translate: 0 -50%;
  width: 3px;
  height: 18px;
  border-radius: 2px;
  background: var(--accent);
}

.rail-icon {
  position: relative;
  display: grid;
  place-items: center;
}

.rail-badge {
  position: absolute;
  top: -5px;
  right: -10px;
  min-width: 15px;
  height: 15px;
  padding: 0 4px;
  border-radius: 8px;
  background: var(--accent);
  color: var(--on-accent);
  font-size: 9.5px;
  font-weight: 600;
  line-height: 15px;
  text-align: center;
  box-shadow: 0 0 0 2px var(--window-bg);
}

.rail-label {
  font-size: 10.5px;
  line-height: 1.2;
}

.rail-account {
  margin-top: auto;
  padding-top: 8px;
  border-top: 1px solid var(--stroke);
}

.account-btn {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 4px;
  width: 100%;
  padding: 8px 2px;
  border: 0;
  border-radius: 8px;
  background: transparent;
  color: var(--ink-2);
  cursor: pointer;
  transition: background-color var(--motion-t-med) var(--motion-ease-out);
}

.account-btn:hover {
  background: var(--hover);
}

.avatar {
  position: relative;
  display: grid;
  place-items: center;
  width: 30px;
  height: 30px;
  border-radius: 50%;
  font-size: 13px;
  font-weight: 600;
}

.avatar--on {
  background: var(--brand);
  color: #fff;
}

.avatar--off {
  color: var(--ink-3);
  box-shadow: inset 0 0 0 1.5px var(--stroke-strong);
  border: 1.5px dashed transparent;
}

.vip-dot {
  position: absolute;
  right: -3px;
  bottom: -3px;
  display: grid;
  place-items: center;
  width: 14px;
  height: 14px;
  border-radius: 50%;
  background: var(--brand);
  color: #fff;
  box-shadow: 0 0 0 2px var(--window-bg);
}

.account-name {
  max-width: 52px;
  overflow: hidden;
  font-size: 10px;
  line-height: 1.2;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.account-pop {
  display: grid;
  gap: 6px;
  min-width: 160px;
}

.account-pop-name {
  display: flex;
  align-items: center;
  gap: 6px;
  margin: 0;
  font-size: 13px;
  font-weight: 600;
  color: var(--ink);
}

.vip-tag {
  color: var(--brand);
  background: color-mix(in srgb, var(--brand) 12%, transparent);
}

.account-pop-mid {
  margin: 0;
  font-size: 11.5px;
  color: var(--ink-3);
}

/* 窄窗收纯图标（设计 §6：FOLD→ICONS）。 */
@media (max-width: 720px) {
  .rail {
    width: 52px;
    padding: 8px 4px;
  }
  .rail-label,
  .account-name {
    display: none;
  }
  .rail-link[aria-current="page"]::before {
    left: -4px;
  }
}

@media (forced-colors: active) {
  .rail {
    border-color: CanvasText;
  }
  .rail-link[aria-current="page"] {
    outline: 1px solid Highlight;
  }
  .rail-link[aria-current="page"]::before {
    background: Highlight;
    forced-color-adjust: none;
  }
  .rail-badge {
    border: 1px solid CanvasText;
  }
}
</style>
