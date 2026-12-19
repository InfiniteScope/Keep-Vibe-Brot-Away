<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { clock } from "../lib/activity";
import type { ChangeReview } from "../lib/types";
import { usePages } from "../lib/ui";

const props = defineProps<{ page: ChangeReview; project: string; preview?: boolean; busy?: boolean; multiple?: boolean }>();
const emit = defineEmits<{ read: []; back: [] }>();
const details = ref(false), toc = ref(false);
const { index, count, item, step, select } = usePages(() => props.page.items, () => { details.value = toc.value = false; });
const showToc = computed(() => count.value > 1 && toc.value);
const focus = computed(() => props.page.focus?.[index.value]);
const title = (i: number) => props.page.focus?.[i]?.question || props.page.items[i]?.title;
const basis = computed(() => {
  const commit = props.page.committed;
  if (commit) {
    const dt = new Date(commit.at * 1000);
    return `${dt.getMonth() + 1} 月 ${dt.getDate()} 日 · ${commit.count} 次提交`;
  }
  if (!props.page.comparedTo) return props.page.initial ? "尚无提交" : "相对最近提交";
  const dt = new Date(props.page.comparedTo * 1000);
  return `对比 ${dt.getMonth() + 1} 月 ${dt.getDate()} 日 ${clock.format(dt)} 的记录`;
});
watch(count, n => {
  if (n <= 1) toc.value = false;
  if (n && index.value >= n) select(0);
});
</script>

<template>
  <section class="changes stack" aria-label="项目变化">
    <div class="basis"><strong :title="project">{{ project }}</strong><span>{{ basis }}</span></div>
    <template v-if="showToc">
      <div class="toc-head spread gap">
        <span class="toc-label">变化目录 · {{ count }} 项</span>
        <button type="button" class="disclosure" @click="toc = false">返回正文</button>
      </div>
      <nav class="toc scrolling" aria-label="变化目录">
        <ul class="toc-list stack">
          <li v-for="(entry, i) in page.items" :key="i + ':' + entry.title">
            <button type="button" class="toc-item flow gap" :class="{ active: i === index }" :title="title(i)"
              :aria-current="i === index ? 'true' : undefined" @click="select(i)">
              <span class="toc-num">{{ i + 1 }}</span>
              <span class="toc-title grow">{{ title(i) }}</span>
            </button>
          </li>
        </ul>
      </nav>
    </template>
    <template v-else-if="item">
      <article class="reading scrolling" :class="{ focused: focus && !details }" :key="index" aria-live="polite">
        <h2>{{ title(index) }}</h2>
        <template v-if="!details && focus">
          <div><h3>已知</h3><p>{{ focus.fact }}</p></div>
          <div><h3>风险</h3><p>{{ focus.risk }}</p></div>
          <div><h3>怎么判</h3><p>{{ focus.check }}</p></div>
        </template>
        <template v-else-if="!details">
          <h3>对你的影响</h3><p>{{ item.impact }}</p>
          <h3>怎么验证<span class="unknown">测试结果未知</span></h3><p>{{ item.check }}</p>
        </template>
        <template v-else>
          <h3>依据 · {{ item.sources.length }} 个位置</h3>
          <div class="source grid" v-for="source in item.sources" :key="source.path + source.detail">
            <code>{{ source.path }}{{ source.line ? " · 第 " + source.line + " 行" : "" }}</code>
            <span>{{ source.detail }}</span>
          </div>
          <p v-if="page.committed" class="scope">回合期间的 {{ page.committed.count }} 次提交，共 {{ page.fileCount }} 个变更文件。行号对应提交 {{ page.committed.head.slice(0, 8) }}。仅凭时间无法判断修改归属。</p>
          <p v-else class="scope">本地工作区共 {{ page.fileCount }} 个变更文件，可能包含其他人或更早的改动。未读取测试结果。</p>
        </template>
      </article>
      <div class="subbar spread gap">
        <button class="disclosure" :aria-expanded="details" @click="details = !details">
          {{ details ? "返回说明" : "查看依据" }} <span aria-hidden="true">{{ details ? "↑" : "↓" }}</span>
        </button>
        <button v-if="count > 1" type="button" class="disclosure" :aria-expanded="showToc" @click="toc = true">变化目录</button>
      </div>
    </template>
    <div v-else class="empty-review stack scrolling" role="status">
      <h2>{{ page.fileCount ? "还没有可确认的行为变化" : "工作区是干净的" }}</h2>
      <p v-if="!page.fileCount">当前仓库没有尚未提交的文件变化。</p>
      <template v-else>
        <p>Git 显示 {{ page.fileCount }} 个文件有变化。仅凭这些改动，还不能判断使用时会有什么不同。</p>
        <div v-for="file in page.examples" :key="file.path" class="file-change flow">
          <code>{{ file.path }}</code><span>{{ file.detail }}</span>
        </div>
        <p class="scope">可以在仓库运行 <code>git status --short</code> 核对完整文件列表。</p>
      </template>
    </div>
    <footer>
      <div v-if="count > 1" class="pager">
        <button aria-label="上一项变化" @click="step(-1)">‹</button>
        <span>{{ index + 1 }} / {{ count }}</span>
        <button aria-label="下一项变化" @click="step(1)">›</button>
      </div>
      <button v-if="multiple && !preview" class="text pressable" @click="emit('back')">全部卡片</button>
      <button v-if="!preview" class="primary end push" :disabled="busy" @click="emit('read')">已读</button>
      <button v-else-if="count > 1" class="tonal end push" @click="step(1)">{{ index + 1 === count ? "回到第一项" : "下一项" }}</button>
    </footer>
  </section>
</template>

<style scoped>
.basis, .file-change span, h3, .toc-label, .toc-item, .disclosure, .pager { font-size: var(--fs-sm); }
.changes { gap: 7px; min-height: 0; flex: 1; padding: 2px 6px 4px; }
.basis, footer, .pager { display: flex; align-items: center; }
.basis { gap: 12px; justify-content: space-between; color: color-mix(in srgb, var(--ink) 74%, var(--surface)); white-space: nowrap; }
.basis strong { overflow: hidden; text-overflow: ellipsis; }
.reading, .empty-review { padding-right: 4px; overflow-wrap: anywhere; user-select: text; }
.empty-review { justify-content: safe center; gap: 9px; }
.file-change { align-items: baseline; justify-content: space-between; gap: 10px; }
.file-change span { white-space: nowrap; }
h2 { font-size: 18px; font-weight: 650; line-height: 1.4; text-wrap: balance; }
h3 { margin: 10px 0 2px; color: var(--secondary); font-weight: 600; }
p { font-size: var(--fs-md); line-height: 1.55; }
.focused > div { margin-top: 10px; line-height: 1.55; }
.focused h3, .focused p { display: inline; }
.focused h3 { font-size: var(--fs-md); margin-right: 7px; }
.scope, .source span { font-size: var(--fs-sm); color: color-mix(in srgb, var(--ink) 74%, var(--surface)); }
.unknown { margin-left: 10px; font-weight: 400; color: color-mix(in srgb, var(--ink) 70%, var(--surface)); }
.source { gap: 2px; margin-bottom: 9px; }
code { font: 12px/1.4 "Cascadia Code", Consolas, monospace; }
.subbar, .toc-head { flex-shrink: 0; }
.toc-label { color: color-mix(in srgb, var(--ink) 74%, var(--surface)); font-variant-numeric: tabular-nums; }
.toc { min-height: 0; overflow-x: hidden; padding-right: 4px; }
.toc-list { list-style: none; margin: 0; padding: 0; gap: 5px; }
.toc-item {
  align-items: flex-start; width: 100%; min-width: 0; padding: 7px 9px; border-radius: 8px; border: 1px solid var(--divider);
  text-align: left; line-height: 1.4;
}
.toc-item:hover { background: color-mix(in srgb, var(--secondary-container) 55%, transparent); }
.toc-item.active {
  background: var(--secondary-container); color: var(--on-secondary-container); border-color: var(--secondary);
  font-weight: 600;
}
.toc-num {
  flex-shrink: 0; min-width: 18px; font-variant-numeric: tabular-nums;
  color: color-mix(in srgb, var(--ink) 66%, var(--surface));
}
.toc-item.active .toc-num { color: inherit; }
.toc-title { overflow-wrap: anywhere; display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden; }
.disclosure { align-self: flex-start; color: var(--secondary); padding: 4px 0; }
.disclosure:hover { text-decoration: underline; }
footer { gap: 6px; border-top: 1px solid var(--divider); padding-top: 8px; }
.pager { gap: 7px; font-variant-numeric: tabular-nums; }
.pager button { width: 30px; height: 30px; border-radius: 50%; font-size: 20px; line-height: 1; }
.pager button:hover { background: var(--secondary-container); color: var(--on-secondary-container); }
.end { min-width: 72px; }
</style>
