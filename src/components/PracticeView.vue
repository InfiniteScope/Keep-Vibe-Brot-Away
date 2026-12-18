<script setup lang="ts">
import { computed, nextTick, onMounted, ref } from "vue";
import { api } from "../lib/api";
import type { PracticeSet } from "../lib/types";

const set = ref<PracticeSet | null>(null);
const error = ref("");
const index = ref(0);
const answer = ref<number | null>(null);
const prompt = ref<HTMLElement | null>(null);
const question = computed(() => set.value?.questions[index.value]);
const last = computed(() => index.value + 1 === set.value?.questions.length);
const letters = ["A", "B", "C"];

async function load() {
  error.value = "";
  try {
    const data = await api.practiceQuestions();
    if (!data.questions.length) throw new Error();
    set.value = data;
    await nextTick();
    prompt.value?.focus();
  } catch (e) {
    error.value = typeof e === "string" ? e : "暂时无法加载题目，请重试。";
  }
}
function next() {
  index.value = last.value ? 0 : index.value + 1;
  answer.value = null;
  nextTick(() => prompt.value?.focus());
}
onMounted(load);
</script>

<template>
  <section v-if="question && set" class="practice" aria-label="单选练习">
    <div class="context">
      <span :title="set.project || '通用练习'">{{ set.project || "Git 基础练习" }}</span>
      <span>单选 · {{ index + 1 }} / {{ set.questions.length }}</span>
    </div>
    <h2 ref="prompt" tabindex="-1">{{ question.prompt }}</h2>
    <template v-if="answer === null">
      <p class="hint">选一项，马上看解析。</p>
      <div class="choices">
        <button v-for="(choice, i) in question.choices" :key="i" class="choice"
          @click="answer = i">
          <span class="letter">{{ letters[i] }}</span>{{ choice }}
        </button>
      </div>
      <button class="kvba-btn text pressable unsure" @click="answer = -1">不知道，看看答案</button>
    </template>
    <template v-else>
      <div class="result" role="status">
        <strong v-if="answer === question.correct" class="feedback">答对了！</strong>
        <p v-else-if="answer !== -1" class="hint">你选了 {{ letters[answer] }} · {{ question.choices[answer] }}</p>
        <p class="solution"><span class="letter">{{ letters[question.correct] }}</span>正确答案是 {{ question.choices[question.correct] }}</p>
        <p>{{ question.explanation }}</p>
        <p class="source">依据 <code>{{ question.source }}</code></p>
      </div>
      <button class="kvba-btn primary next" @click="next">{{ last ? "再练一遍" : "下一题" }}</button>
    </template>
  </section>
  <div v-else class="loading" role="status">
    <p>{{ error || "正在准备题目…" }}</p>
    <button v-if="error" class="kvba-btn outlined" @click="load">重试</button>
  </div>
</template>

<style scoped>
.practice, .loading {
  flex: 1;
  overflow-y: auto;
  display: flex;
  flex-direction: column;
  padding: 6px 8px;
  gap: 10px;
}
.loading { align-items: center; justify-content: center; text-align: center; }
.context, .hint, .source {
  color: var(--md-on-surface-variant);
  font-size: var(--fs-sm);
  line-height: 1.6;
}
.context {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  white-space: nowrap;
  font-variant-numeric: tabular-nums;
}
.context span:first-child {
  text-overflow: ellipsis;
  overflow: hidden;
}
.context span:last-child { color: var(--md-secondary); font-weight: 600; }
h2 {
  font-size: 18px;
  font-weight: 600;
  line-height: 1.45;
  text-wrap: balance;
  margin-top: 5px;
  outline: none;
}
.choices { display: grid; gap: 9px; margin-top: 4px; }
.choice, .solution {
  display: flex;
  align-items: center;
  gap: 12px;
  text-align: left;
  min-height: 46px;
  border-radius: var(--r-m);
  padding: 8px 12px;
  font-size: var(--fs-md);
  font-weight: 500;
}
.choice { border: 1px solid var(--md-outline-variant); }
.letter {
  display: grid;
  place-items: center;
  flex: none;
  width: 24px;
  height: 24px;
  background: var(--md-surface-variant);
  color: var(--md-on-surface-variant);
  border-radius: var(--r-s);
  font-size: var(--fs-sm);
  font-weight: 600;
}
.choice:hover, .choice:focus-visible { border-color: var(--md-secondary); }
.choice:hover .letter, .choice:focus-visible .letter, .solution {
  background: var(--md-secondary-container);
  color: var(--on-secondary-container);
}
.result {
  display: grid;
  gap: 9px;
  line-height: 1.65;
  user-select: text;
  margin-top: 3px;
}
.feedback { color: var(--md-secondary); }
.solution { font-weight: 600; }
.solution .letter { background: var(--md-surface); color: var(--md-secondary); }
.source code {
  font: 12px/1.5 "Cascadia Code", Consolas, monospace;
  overflow-wrap: anywhere;
}
.unsure, .next { flex: none; margin-top: auto; }
.unsure { align-self: center; }
</style>
