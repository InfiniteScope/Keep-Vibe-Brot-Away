import { computed, onMounted, onUnmounted, ref, shallowReactive, toRefs } from "vue";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { api } from "./api";

// Registration itself crosses IPC. A component may be gone before its handle arrives.
function subscribe(start: () => Promise<() => void>) {
  let cleanup: Promise<() => void> | undefined;
  onMounted(() => { cleanup = start().catch(() => () => {}); });
  onUnmounted(() => void cleanup?.then(off => off()));
}

export const useEvent = <T = void>(name: string, run: (payload: T) => void) =>
  subscribe(() => listen<T>(name, e => run(e.payload)));
export const useFocus = (run: (focused: boolean) => void) => subscribe(() => getCurrentWindow().onFocusChanged(e => run(e.payload)));

export function useWindow<K extends keyof WindowEventMap>(name: K, run: (event: WindowEventMap[K]) => void, capture = false) {
  onMounted(() => window.addEventListener(name, run, capture));
  onUnmounted(() => window.removeEventListener(name, run, capture));
}

export function useTimer() {
  let id: number | undefined;
  onUnmounted(() => clearTimeout(id));
  return (task?: () => void, ms?: number) => {
    clearTimeout(id);
    if (task) id = window.setTimeout(task, ms);
  };
}

export function useFlash(ms: number) {
  const message = ref(""), schedule = useTimer();
  return [message, (text: string) => {
    message.value = text;
    schedule(() => { message.value = ""; }, ms);
  }] as const;
}

// Serialize side effects in one panel. Reads use versioned snapshots below.
export function useAction(onError: (message: string) => void, before?: () => void) {
  const busy = ref(false);
  const action = <A extends unknown[]>(task: (...args: A) => Promise<void>) => async (...args: A) => {
    if (busy.value) return;
    busy.value = true;
    try { before?.(); await task(...args); }
    catch (e) { onError(String(e)); }
    finally { busy.value = false; }
  };
  return [busy, action] as const;
}

export const writeClipboard = async (text: string) => {
  try { await navigator.clipboard.writeText(text); return true; } catch { return false; }
};

export function usePages<T>(rows: () => T[] | undefined, reset?: () => void) {
  const index = ref(0), count = computed(() => rows()?.length ?? 0), item = computed(() => rows()?.[index.value]);
  function select(i: number) { index.value = i; reset?.(); }
  const step = (delta: number) => count.value && select((index.value + delta + count.value) % count.value);
  return { index, count, item, select, step };
}

// Keep a late response from undoing the most recent click or event.
export function useSnapshot<T>(read: () => Promise<T>, initial: T, keepOnFailure = false) {
  const state = shallowReactive({ data: initial, error: "", loading: false });
  let version = 0;
  function finish(request: number, data: T, error = "") {
    if (request === version) Object.assign(state, { data, error, loading: false });
  }
  const reset = () => finish(++version, initial);
  async function refresh() {
    const request = ++version;
    state.loading = true;
    try { finish(request, await read()); }
    catch (e) { finish(request, keepOnFailure ? state.data : initial, String(e) || "读取失败"); }
  }
  onUnmounted(reset);
  return { ...toRefs(state), reset, refresh };
}

export function useQueue() {
  const queue = useSnapshot(api.queueListen, [], true);
  for (const name of ["card:new", "card:dismissed", "card:updated"]) useEvent(name, queue.refresh);
  onMounted(queue.refresh);
  return queue;
}
