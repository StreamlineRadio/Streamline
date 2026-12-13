<script lang="ts">
	import { SelectField } from '@streamline/components';
	import { m } from '../paraglide/messages.js';
	import { commands, type AudioHost } from './bindings';

	let { current }: { current: AudioHost } = $props();

	const labels: Record<AudioHost, () => string> = {
		auto: m.settings_audio_host_auto,
		pipewire: m.settings_audio_host_pipewire,
		pulseaudio: m.settings_audio_host_pulseaudio,
		alsa: m.settings_audio_host_alsa
	};

	let hosts = $state<AudioHost[]>([]);
	commands
		.audioHosts()
		.then((offered) => (hosts = offered))
		.catch((err) => console.warn('cannot read the audio hosts', err));

	function choose(host: AudioHost) {
		commands
			.settingsSet('audio.host', host)
			.catch((err) => console.warn('cannot store the audio host', err));
	}
</script>

{#if hosts.length > 1}
	<div class="flex items-end gap-3 px-4 pt-2">
		<p class="pb-2 text-xs text-primary-400">{m.settings_audio_host_hint()}</p>
		<div class="w-40">
			<SelectField label={m.settings_audio_host()} bind:value={() => current, choose}>
				{#each hosts as host (host)}
					<option value={host}>{labels[host]()}</option>
				{/each}
			</SelectField>
		</div>
	</div>
{/if}
