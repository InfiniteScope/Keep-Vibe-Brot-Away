<script setup lang="ts">
import { computed, nextTick, onMounted, ref, watch } from "vue";
import { api } from "../lib/api";
import { usePages, useSnapshot } from "../lib/ui";

const prompt = ref<HTMLElement>(), answer = ref<number | null>(null);
const { data: set, error, refresh: load } = useSnapshot(async () => {
  const fail = "暂时无法加载题目，请重试。";
  const data = await api.practiceQuestions().catch(e => { throw typeof e === "string" ? e : fail; });
  if (!data.questions.length) throw fail;
  return data;
}, null);
const { index, count, item: question, step } = usePages(() => set.value?.questions);
const last = computed(() => index.value + 1 === count.value), letters = "ABC";

const focus = () => nextTick(() => prompt.value?.focus());
watch(set, focus);
function next() { answer.value = null; step(1); focus(); }
onMounted(load);
</script>

<template>
  <section v-if="question && set" class="practice stack scrolling" aria-label="单选练习">
    <div class="context spread">
      <span :title="set.project || '通用练习'">{{ set.project || "Git 基础练习" }}</span>
      <span>单选 · {{ index + 1 }} / {{ count }}</span>
    </div>
    <h2 ref="prompt" tabindex="-1">{{ question.prompt }}</h2>
    <template v-if="answer === null">
      <p class="hint">选一项，马上看解析。</p>
      <div class="choices grid">
        <button v-for="(choice, i) in question.choices" :key="i" class="choice line" @click="answer = i">
          <span class="letter grid">{{ letters[i] }}</span>{{ choice }}
        </button>
      </div>
      <button class="text pressable unsure" @click="answer = -1">不知道，看看答案</button>
    </template>
    <template v-else>
      <div class="result grid" role="status">
        <strong v-if="answer === question.correct" class="feedback">答对了！</strong>
        <p v-else-if="answer !== -1" class="hint">你选了 {{ letters[answer] }} · {{ question.choices[answer] }}</p>
        <p class="solution line"><span class="letter grid">{{ letters[question.correct] }}</span>正确答案是 {{ question.choices[question.correct] }}</p>
        <p>{{ question.explanation }}</p>
        <p class="source">依据 <code>{{ question.source }}</code></p>
      </div>
      <button class="primary next" @click="next">{{ last ? "再练一遍" : "下一题" }}</button>
    </template>
  </section>
  <div v-else class="loading stack scrolling" role="status">
    <p>{{ error || "正在准备题目…" }}</p>
    <button v-if="error" class="outlined" @click="load">重试</button>
  </div>
</template>

<style scoped>
.practice, .loading { padding: 6px 8px; gap: 10px; }
.loading { align-items: center; justify-content: center; text-align: center; }
.context, .hint, .source { color: var(--subtle); font-size: var(--fs-sm); line-height: 1.6; }
.context { gap: 12px; white-space: nowrap; font-variant-numeric: tabular-nums; }
.context span:first-child { text-overflow: ellipsis; overflow: hidden; }
.context span:last-child { color: var(--secondary); font-weight: 600; }
h2 { font-size: 18px; line-height: 1.45; text-wrap: balance; margin-top: 5px; outline: none; }
.choices { gap: 9px; margin-top: 4px; }
.choice, .solution {
  gap: 12px; text-align: left; min-height: 46px; border-radius: var(--r-m); padding: 8px 12px; font-size: var(--fs-md);
  font-weight: 500;
}
.choice { border: 1px solid var(--divider); }
h2, .letter, .solution { font-weight: 600; }
.letter {
  place-items: center; flex: none; width: 24px; height: 24px; background: var(--tint); color: var(--subtle);
  border-radius: var(--r-s); font-size: var(--fs-sm);
}
.choice:hover, .choice:focus-visible { border-color: var(--secondary); }
.choice:hover .letter, .choice:focus-visible .letter, .solution {
  background: var(--secondary-container); color: var(--on-secondary-container);
}
.result { gap: 9px; line-height: 1.65; user-select: text; margin-top: 3px; }
.feedback, .solution .letter { color: var(--secondary); }
.solution .letter { background: var(--surface); }
.source code { font: 12px/1.5 "Cascadia Code", Consolas, monospace; overflow-wrap: anywhere; }
.unsure, .next { flex: none; margin-top: auto; }
.unsure { align-self: center; }
</style>
