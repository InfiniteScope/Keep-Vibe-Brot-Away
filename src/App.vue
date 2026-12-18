<script setup lang="ts">
// 按窗口 label 分发视图:胶囊 / 面板 / 设置
import { getCurrentWindow } from "@tauri-apps/api/window";
import CapsuleDot from "./components/CapsuleDot.vue";
import CapsulePanel from "./components/CapsulePanel.vue";
import SettingsView from "./components/SettingsView.vue";

// Resolve the native label before mounting. Otherwise each hidden webview
// briefly mounts a dot and subscribes to queue and activity events twice.
const label = getCurrentWindow().label;
document.body.dataset.label = label;
document.body.classList.toggle("label-transparent", label !== "settings");
document.body.classList.toggle("label-settings", label === "settings");
</script>

<template>
  <CapsuleDot v-if="label === 'capsule-dot'" />
  <CapsulePanel v-else-if="label === 'capsule-panel'" />
  <SettingsView v-else-if="label === 'settings'" />
</template>
