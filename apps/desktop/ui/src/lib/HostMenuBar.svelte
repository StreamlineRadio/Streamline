<script lang="ts">
	import { m } from '../paraglide/messages.js';
	import { commands, type AudioHost } from './bindings';
	import MenuBar, { type Menu } from './MenuBar.svelte';

	let {
		audioHost,
		snapWindows,
		version
	}: { audioHost: AudioHost; snapWindows: boolean; version: string } = $props();

	const hostLabels: Record<AudioHost, () => string> = {
		auto: m.settings_audio_host_auto,
		pipewire: m.settings_audio_host_pipewire,
		pulseaudio: m.settings_audio_host_pulseaudio,
		alsa: m.settings_audio_host_alsa
	};

	const helpActions = [
		{
			id: 'documentation',
			label: m.help_documentation,
			open: () => commands.openHelpLink('documentation')
		},
		{
			id: 'report-issue',
			label: m.help_report_issue,
			open: () => commands.openHelpLink('reportIssue')
		},
		{
			id: 'check-updates',
			label: m.help_check_updates,
			open: () => commands.openHelpLink('releases')
		},
		{ id: 'logs', label: m.help_open_logs, open: () => commands.openLogsFolder(), apart: true }
	];

	let hosts = $state<AudioHost[]>([]);
	commands
		.audioHosts()
		.then((offered) => (hosts = offered))
		.catch((err) => console.warn('cannot read the audio hosts', err));

	function chooseHost(host: AudioHost) {
		commands
			.settingsSet('audio.host', host)
			.catch((err) => console.warn('cannot store the audio host', err));
	}

	function chooseSnapWindows() {
		commands
			.settingsSet('ui.snapWindows', !snapWindows)
			.catch((err) => console.warn('cannot save the snap setting', err));
	}

	// Until the Settings window (SHL-06) has an Audio section. Where there is no host to pick, the
	// title stays, so the titles after it keep their places.
	const menus = $derived<Menu[]>([
		{
			id: 'audio',
			label: m.menu_audio(),
			disabled: hosts.length < 2,
			entries: [
				...hosts.map((host) => ({
					id: host,
					label: hostLabels[host](),
					kind: 'radio' as const,
					checked: host === audioHost,
					onchoose: () => chooseHost(host)
				})),
				{ id: 'hint', label: m.settings_audio_host_hint(), kind: 'info', apart: true }
			]
		},
		{
			id: 'view',
			label: m.menu_view(),
			entries: [
				{
					id: 'snap-windows',
					label: m.snap_windows(),
					kind: 'check',
					checked: snapWindows,
					onchoose: chooseSnapWindows
				}
			]
		},
		{
			id: 'help',
			label: m.help_menu(),
			entries: [
				{ id: 'version', label: m.help_version({ version }), kind: 'info' },
				...helpActions.map((action, index) => ({
					id: action.id,
					label: action.label(),
					apart: index === 0 || action.apart,
					onchoose: () =>
						action.open().catch((err: unknown) => console.warn(`cannot open ${action.id}`, err))
				}))
			]
		}
	]);
</script>

<MenuBar {menus} />
