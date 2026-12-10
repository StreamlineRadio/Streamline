<script lang="ts">
	import { StatusBar } from '@streamline/components';
	import { commands } from './lib/bindings';
	import { m } from './paraglide/messages.js';

	let version = $state('');
	// Without Tauri (plain vite) there is no IPC: the status bar then shows no version.
	commands
		.appVersion()
		.then((value) => (version = value))
		.catch(() => {});
</script>

<div class="flex h-screen w-screen flex-col overflow-hidden bg-primary-950 text-primary-100">
	<main class="flex-1 p-4">
		<h1 class="text-lg font-semibold">{m.app_name()}</h1>
	</main>
	<StatusBar {version} />
</div>
