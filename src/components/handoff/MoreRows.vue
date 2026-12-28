<script setup lang="ts" generic="T">
defineProps<{ items: T[]; limit: number; label: string }>();
defineSlots<{ default(props: { item: T }): unknown }>();
const expanded = defineModel<boolean>("expanded", { default: false });
</script>

<template>
  <slot v-for="item in expanded ? items : items.slice(0, limit)" :item="item" />
  <button v-if="items.length > limit" class="reading-link" :aria-expanded="expanded" @click="expanded = !expanded">
    {{ expanded ? "收起" + label : "再看其余 " + (items.length - limit) + " 项" + label }}
  </button>
</template>
