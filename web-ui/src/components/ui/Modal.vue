<script setup lang="ts">
import { onMounted, onUnmounted } from 'vue'

defineProps<{ title?: string }>()
const emit = defineEmits<{ (event: 'close'): void }>()

const onKeydown = (e: KeyboardEvent) => {
  if (e.key === 'Escape') emit('close')
}

onMounted(() => window.addEventListener('keydown', onKeydown))
onUnmounted(() => window.removeEventListener('keydown', onKeydown))
</script>

<template>
  <Teleport to="body">
    <div class="modal-backdrop" @click.self="$emit('close')">
      <div class="modal" role="dialog" aria-modal="true">
        <div class="modal-header">
          <span class="title">{{ title }}</span>
          <button class="close" aria-label="Close" @click="$emit('close')">✕</button>
        </div>
        <div class="modal-content">
          <slot />
        </div>
      </div>
    </div>
  </Teleport>
</template>

<style lang="scss" scoped>
.modal-backdrop {
  position: fixed;
  inset: 0;
  z-index: 100;
  display: flex;
  align-items: center;
  justify-content: center;
  padding: 2rem 1rem;
  background: hsl(var(--c-bg) / 0.75);
}

.modal {
  display: flex;
  flex-direction: column;
  width: 100%;
  max-width: 1024px;
  max-height: 100%;
  border: 1px solid hsl(var(--c-fg));
  box-shadow: 4px 4px hsl(var(--c-shadow));
  background: hsl(var(--c-bg));
  border-radius: var(--b-r-s);
  font-family: var(--t-family-mono);
  font-size: var(--t-fs-s);

  > .modal-header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding: 4px 8px;
    border-bottom: 1px solid hsl(var(--c-fg));

    > .title {
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }

    > .close {
      cursor: pointer;
    }
  }

  > .modal-content {
    padding: 8px;
    overflow: auto;
  }
}
</style>
