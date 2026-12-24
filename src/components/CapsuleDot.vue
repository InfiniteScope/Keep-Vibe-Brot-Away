<script setup lang="ts">
// 悬浮胶囊 idle 态:40px 圆点 / 拖拽(逻辑→物理像素按 dpr 换算) / 边缘吸附 / 单击展开面板 / 右键菜单
// 说明:窗口 48×48(圆点 40 + 4px 余量),非交互区≈0,无需点击穿透状态机
import { ref } from "vue";
import { getCurrentWindow, PhysicalPosition } from "@tauri-apps/api/window";
import { Menu } from "@tauri-apps/api/menu";
import { api } from "../lib/api";
import { useActivity } from "../lib/activity";
import { useEvent, useQueue, useTimer } from "../lib/ui";

const win = getCurrentWindow();
const { activity, stats } = useActivity();
const { data: cards, refresh } = useQueue();
const dragging = ref(false), schedule = useTimer();
useEvent("panel:closed", refresh);

let drag: { start: PointerEvent; origin?: PhysicalPosition; target?: PhysicalPosition; scale: number } | null;
let suppressClick = false;

async function onPointerDown(e: PointerEvent) {
  if (e.button !== 0 || drag) return;
  (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
  drag = { start: e, scale: window.devicePixelRatio || 1 };
  const pos = await win.outerPosition().catch(() => undefined);
  if (drag?.start === e) drag.origin = pos;
}

function onPointerMove(e: PointerEvent) {
  if (!drag?.origin || e.pointerId !== drag.start.pointerId) return;
  const { origin, start, scale } = drag;
  const dx = e.screenX - start.screenX, dy = e.screenY - start.screenY;
  if (!dragging.value && Math.hypot(dx, dy) <= 4) return;
  dragging.value = true;
  drag.target = new PhysicalPosition(Math.round(origin.x + dx * scale), Math.round(origin.y + dy * scale));
  win.setPosition(drag.target).catch(() => {});
}

async function onPointerUp(e: PointerEvent) {
  if (drag?.start.pointerId !== e.pointerId) return;
  const target = drag.target;
  drag = null;
  dragging.value = false;
  if (!target) return;
  suppressClick = true;
  schedule(() => { suppressClick = false; }, 300);
  try {
    const [x, y] = await api.dockSnap(target.x, target.y);
    if (!drag) await win.setPosition(new PhysicalPosition(x, y));
  } catch { /* 吸附失败保持原位 */ }
}

async function onClick() {
  if (suppressClick) { suppressClick = false; return; }
  await refresh();
  await api.panelOpen("popup");
}

let menu: Menu | undefined;
async function onContextMenu() {
  menu ??= await Menu.new({ items: [
    { id: "tip", text: "来一道题", action: () => api.panelOpen("practice") },
    { id: "settings", text: "打开设置…", action: () => api.settingsOpen() },
    { id: "hide", text: "隐藏胶囊(仅托盘)", action: () => api.capsuleHide() },
    { item: "Separator" },
    { id: "quit", text: "退出", action: () => api.quitApp() },
  ] });
  await menu.popup();
}
</script>

<template>
  <div class="kvba-dot-shell line">
    <div class="kvba-dot pressable line" :class="{ dragging, live: activity.active }"
      :title="stats?.codexPending || activity.sessions.length || activity.active ? activity.title : 'KVBA 项目伴读'"
      @pointerdown="onPointerDown" @pointermove="onPointerMove" @pointerup="onPointerUp" @pointercancel="onPointerUp"
      @click="onClick" @contextmenu.prevent="onContextMenu">
      <!-- 包豪斯三角标(品牌记号) -->
      <svg class="dot-mark" viewBox="0 0 16 12" aria-hidden="true">
        <path d="M1 1h14L8 11z" fill="var(--on-primary)" />
      </svg>
      <span v-if="cards.length > 0" class="dot-badge">{{ cards.length > 9 ? "9+" : cards.length }}</span>
    </div>
  </div>
</template>

<style scoped>
.kvba-dot-shell { width: 48px; height: 48px; justify-content: center; }
.kvba-dot {
  position: relative; width: 40px; height: 40px; border-radius: var(--r-full); background: var(--primary);
  box-shadow: var(--shadow-2); justify-content: center; touch-action: none;
  transition: transform var(--dur-2) var(--ease-out), box-shadow var(--dur-2) ease, background-color var(--dur-2) ease;
}
.kvba-dot:hover { transform: scale(1.08); }
.kvba-dot.live::after {
  content: ""; position: absolute; left: 0; bottom: 0; width: 10px; height: 10px; border-radius: 50%;
  background: var(--secondary); border: 2px solid var(--surface);
}
.kvba-dot.dragging { transform: scale(1.12); box-shadow: var(--shadow-3); }

/* 包豪斯记号:倒三角 */
.dot-mark { width: 16px; height: 12px; display: block; transition: transform var(--dur-3) var(--ease-out); }
.kvba-dot:hover .dot-mark { transform: translateY(2px); }
.dot-badge {
  position: absolute; top: -6px; right: -6px; min-width: 18px; height: 18px; padding: 0 5px; border-radius: var(--r-full);
  background: var(--tertiary-container); border: 2px solid var(--surface); color: var(--on-tertiary-container); font-size: 11px; font-weight: 600;
  line-height: 14px; text-align: center; box-shadow: var(--shadow-1);
}
</style>
