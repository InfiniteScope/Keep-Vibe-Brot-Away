<script setup lang="ts">
import { computed, nextTick, onMounted, ref, watch } from "vue";
import { api } from "../lib/api";
import { useAction, useEvent, useFocus, useSnapshot } from "../lib/ui";

const emit = defineEmits<{ resolved: [] }>();
const labels = { exit: "退出", disconnect: "断开", switch: "切换" };
const dialog = ref<HTMLDialogElement>(), keep = ref<HTMLButtonElement>();
const { data: request, refresh: read, error, reset } = useSnapshot(api.codexLeavePrompt, null);
const expected = ref(false);
const identity = computed(() => request.value?.id ?? (error.value && expected.value ? "unavailable" : null));
async function refresh() {
  expected.value = true;
  await read();
  expected.value = !!(request.value || error.value);
}
const failure = ref("");
const [busy, action] = useAction(message => { failure.value = message; });
const resolve = action(async (discard: boolean) => {
  if (!request.value) return;
  failure.value = "";
  try {
    await api.codexResolveLeave(request.value.id, discard);
  } finally {
    await refresh();
    emit("resolved");
  }
});

// Read the current request from the owner. An early or delayed notification
// is only a wake-up, never permission to discard the next batch.
useEvent("settings:leave", refresh);
useFocus(focused => focused && (identity.value ? refresh() : read()));
onMounted(read);
defineExpose({ refresh });
watch(identity, async id => {
  failure.value = "";
  dialog.value?.close();
  if (!id) return;
  await nextTick();
  if (identity.value !== id) return;
  dialog.value?.showModal();
  keep.value?.focus();
});
</script>

<template>
  <dialog v-if="identity" :key="identity" ref="dialog" aria-labelledby="leave-title" aria-describedby="leave-detail"
    @cancel.prevent="request ? resolve(false) : reset()">
    <template v-if="request">
      <h2 id="leave-title">{{ request.count }} 条 Codex 事件尚未保存</h2>
      <p id="leave-detail">保持连接会按顺序自动重试。现在{{ labels[request.action] }}会丢失这些本地回合记录，原始对话和已保存的历史不受影响。</p>
      <p v-if="failure" role="alert">{{ failure }}</p>
      <footer>
        <button ref="keep" type="button" class="primary" autofocus :disabled="busy" @click="resolve(false)">继续保存</button>
        <button type="button" class="text discard" :disabled="busy" @click="resolve(true)">放弃 {{ request.count }} 条并{{ labels[request.action] }}</button>
      </footer>
    </template>
    <template v-else>
      <h2 id="leave-title">暂时无法核实保存状态</h2>
      <p id="leave-detail" role="alert">请重新读取，核对连接状态和待保存数量。</p>
      <footer>
        <button ref="keep" type="button" class="primary" autofocus @click="refresh">重新读取</button>
        <button type="button" class="text" @click="reset">返回设置</button>
      </footer>
    </template>
  </dialog>
</template>

<style scoped>
dialog {
  margin: auto; width: min(390px, 100% - 28px); max-width: none;
  padding: 20px; border: 1px solid var(--divider); border-radius: var(--r-l);
  background: var(--surface); color: var(--ink); box-shadow: var(--shadow-3); overflow-wrap: anywhere;
}
dialog::backdrop { background: rgb(16 12 20 / 40%); }
h2 { font-size: 18px; line-height: 1.4; }
p { margin-top: 10px; color: var(--muted); font-size: var(--fs-md); line-height: 1.65; }
[role=alert], .discard { color: var(--error); }
footer { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 8px; margin-top: 18px; }
button { min-height: 36px; height: auto; }
</style>
