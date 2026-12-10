<script lang="ts" module>
	export interface ToastItem {
		id: string;
		message: string;
		type: 'error' | 'warning' | 'success' | 'info';
		durationMs: number;
	}
</script>

<script lang="ts">
	import { fly } from 'svelte/transition';
	import Toast from './Toast.svelte';

	let toasts = $state<ToastItem[]>([]);

	export function addToast(message: string, type: ToastItem['type'] = 'info', durationMs = 8000) {
		const id = crypto.randomUUID();
		toasts = [...toasts, { id, message, type, durationMs }];
	}

	function removeToast(id: string) {
		toasts = toasts.filter((t) => t.id !== id);
	}
</script>

<div class="fixed right-4 bottom-12 z-50 flex flex-col gap-2">
	{#each toasts as toast (toast.id)}
		<div in:fly={{ x: 24, duration: 200 }}>
			<Toast
				message={toast.message}
				type={toast.type}
				durationMs={toast.durationMs}
				onClose={() => removeToast(toast.id)}
			/>
		</div>
	{/each}
</div>
