<script lang="ts">
	import { m } from '../paraglide/messages.js';
	import { commands, type AudioHost } from './bindings';
	import MenuBar, { type Menu } from './MenuBar.svelte';

	let {
		audioHost,
		snapWindows,
		dmabufRenderer,
		version,
		backgroundModules,
		plugins,
		onbringwindowsintoview,
		onopensettings,
		onremoveplugin
	}: {
		audioHost: AudioHost;
		snapWindows: boolean;
		dmabufRenderer: boolean;
		version: string;
		/** The modules without a window that have settings. */
		backgroundModules: { moduleId: string; name: string }[];
		/** Those that are installed. */
		plugins: { moduleId: string; name: string }[];
		onbringwindowsintoview: () => void;
		onopensettings: (moduleId: string) => void;
		onremoveplugin: (moduleId: string) => void;
	} = $props();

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

	// WebKitGTK is the web view on Linux only, and the renderer is read at the next start.
	const onLinux = /linux/i.test(navigator.userAgent);

	function chooseDmabufRenderer() {
		commands
			.settingsSet('ui.dmabufRenderer', !dmabufRenderer)
			.catch((err) => console.warn('cannot save the DMABUF renderer setting', err));
	}

	function installPlugin() {
		commands
			.pluginInstallPick()
			.catch((err) => console.warn('cannot let the user pick a plugin', err));
	}

	function chooseSnapWindows() {
		commands
			.settingsSet('ui.snapWindows', !snapWindows)
			.catch((err) => console.warn('cannot save the snap setting', err));
	}

	// Until the global Settings dialog has an Audio section, and the list of plugins the settings of
	// those without a window (#312). Where there is nothing to pick, the entry stays, greyed out, so
	// nothing on the bar changes when the list of hosts arrives, or when a module is loaded.
	const menus = $derived<Menu[]>([
		{
			id: 'settings',
			label: m.menu_settings(),
			entries: [
				{ id: 'install-plugin', label: m.plugin_install_menu(), onchoose: installPlugin },
				{
					id: 'remove-plugin',
					label: m.plugin_remove_menu(),
					disabled: plugins.length === 0,
					entries: plugins.map(({ moduleId, name }) => ({
						id: moduleId,
						label: name,
						onchoose: () => onremoveplugin(moduleId)
					}))
				},
				{
					id: 'background-modules',
					label: m.settings_background_modules(),
					disabled: backgroundModules.length === 0,
					entries: backgroundModules.map(({ moduleId, name }) => ({
						id: moduleId,
						label: name,
						onchoose: () => onopensettings(moduleId)
					}))
				},
				// Graphics has one entry, on the line of its own, so the pointer goes straight into its
				// submenu. Audio host comes last: an entry under it would close its submenu when the pointer
				// goes diagonally from Audio host into the submenu.
				...(onLinux
					? [
							{
								id: 'graphics',
								label: m.settings_graphics(),
								entries: [
									{
										id: 'dmabuf-renderer',
										label: m.settings_dmabuf_renderer(),
										kind: 'check' as const,
										checked: dmabufRenderer,
										onchoose: chooseDmabufRenderer
									},
									{
										id: 'dmabuf-renderer-hint',
										label: m.settings_dmabuf_renderer_hint(),
										kind: 'info' as const,
										apart: true
									}
								]
							}
						]
					: []),
				{
					id: 'audio-host',
					label: m.settings_audio_host(),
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
				}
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
				},
				{
					id: 'bring-windows-into-view',
					label: m.bring_windows_into_view(),
					apart: true,
					onchoose: onbringwindowsintoview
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
