<script lang="ts">
	import { faPlus } from '@fortawesome/free-solid-svg-icons';
	import { m } from '../paraglide/messages.js';
	import { getLocale } from '../paraglide/runtime.js';
	import type { AddableModule } from '../modules/addable-modules';
	import type { ClockDevice } from './audio-clock';
	import { commands, type AudioHost, type LayoutSummary } from './bindings';
	import MenuBar, { type Menu } from './MenuBar.svelte';

	let {
		audioClock,
		clockDevices,
		audioBuffer,
		audioHost,
		snapWindows,
		askBeforeClosing,
		dmabufRenderer,
		version,
		backgroundModules,
		plugins,
		modules,
		layouts,
		onbringwindowsintoview,
		onopensettings,
		onremoveplugin,
		onaddmodule,
		onswitchlayout
	}: {
		/** The clock that is stored: `auto`, `timer` or the id of a device. */
		audioClock: string;
		clockDevices: ClockDevice[];
		/** The frames that are stored. A device can run at another size. */
		audioBuffer: number;
		audioHost: AudioHost;
		snapWindows: boolean;
		askBeforeClosing: boolean;
		dmabufRenderer: boolean;
		version: string;
		/** The modules without a window that have settings. */
		backgroundModules: { moduleId: string; name: string }[];
		/** The modules the user can add a window of. */
		modules: AddableModule[];
		layouts: LayoutSummary[];
		/** Those that are installed. */
		plugins: { moduleId: string; name: string }[];
		onbringwindowsintoview: () => void;
		onopensettings: (moduleId: string) => void;
		onremoveplugin: (moduleId: string) => void;
		onaddmodule: (module: AddableModule) => void;
		onswitchlayout: (layoutId: string) => void;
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

	/**
	 * The devices from when the menu opened. The list stays as it is until it closes, so nothing moves
	 * under the pointer when a device comes or goes.
	 */
	let offeredClocks = $state.raw<ClockDevice[]>([]);

	function clockLabel({ name, isInput, isThere, isPluggedIn }: ClockDevice) {
		const device = isInput ? m.settings_audio_clock_input({ device: name }) : name;
		if (isThere) return device;
		return isPluggedIn
			? m.settings_audio_clock_not_in_use({ device })
			: m.settings_audio_clock_missing({ device });
	}

	const clocks = $derived([
		{ id: 'auto', label: m.settings_audio_clock_auto() },
		{ id: 'timer', label: m.settings_audio_clock_timer() },
		...offeredClocks.map((device) => ({ id: device.id, label: clockLabel(device) }))
	]);

	function chooseClock(clockId: string) {
		commands
			.settingsSet('audio.clock', clockId)
			.catch((err) => console.warn('cannot store the audio clock', err));
	}

	const DEFAULT_BUFFER = 256;
	const BUFFERS = [64, 128, DEFAULT_BUFFER, 512, 1024];
	const ENGINE_FRAMES_PER_MILLISECOND = 48;

	const milliseconds = new Intl.NumberFormat(getLocale(), {
		minimumFractionDigits: 1,
		maximumFractionDigits: 1
	});
	const bufferTexts = (frames: number) => ({
		frames: String(frames),
		milliseconds: milliseconds.format(frames / ENGINE_FRAMES_PER_MILLISECOND)
	});

	function bufferLabel(frames: number) {
		const buffer = m.settings_audio_buffer_frames(bufferTexts(frames));
		return frames === DEFAULT_BUFFER ? m.settings_audio_buffer_default({ buffer }) : buffer;
	}

	/** What the devices that play ran at when the menu opened, where that isn't what the user picked. */
	const otherBuffers = $derived(
		offeredClocks.flatMap(({ id, name, isInput, bufferFrames }) =>
			isInput || bufferFrames === null || bufferFrames === audioBuffer
				? []
				: [
						{
							id: `in-use-${id}`,
							label: m.settings_audio_buffer_in_use({ device: name, ...bufferTexts(bufferFrames) })
						}
					]
		)
	);

	function chooseBuffer(frames: number) {
		commands
			.settingsSet('audio.bufferFrames', frames)
			.catch((err) => console.warn('cannot store the audio buffer', err));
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

	function chooseAskBeforeClosing() {
		commands
			.settingsSet('ui.askBeforeClosingWindow', !askBeforeClosing)
			.catch((err) => console.warn('cannot save the setting of the close question', err));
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
				// submenu.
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
				},
				{
					id: 'audio-clock',
					label: m.settings_audio_clock(),
					entries: [
						...clocks.map(({ id, label }) => ({
							id,
							label,
							kind: 'radio' as const,
							checked: id === audioClock,
							onchoose: () => chooseClock(id)
						})),
						{ id: 'hint', label: m.settings_audio_clock_hint(), kind: 'info', apart: true }
					]
				},
				{
					id: 'audio-buffer',
					label: m.settings_audio_buffer(),
					entries: [
						...BUFFERS.map((frames) => ({
							id: String(frames),
							label: bufferLabel(frames),
							kind: 'radio' as const,
							checked: frames === audioBuffer,
							onchoose: () => chooseBuffer(frames)
						})),
						{ id: 'hint', label: m.settings_audio_buffer_hint(), kind: 'info', apart: true },
						...otherBuffers.map(({ id, label }) => ({ id, label, kind: 'info' as const }))
					]
				}
			]
		},
		{
			id: 'view',
			label: m.menu_view(),
			entries: [
				...(layouts.length > 1
					? [
							{
								id: 'layout',
								label: m.menu_layout(),
								entries: layouts.map(({ id, name, isActive }) => ({
									id,
									label: name,
									kind: 'radio' as const,
									checked: isActive,
									onchoose: () => onswitchlayout(id)
								}))
							}
						]
					: []),
				{
					id: 'snap-windows',
					label: m.snap_windows(),
					kind: 'check',
					checked: snapWindows,
					onchoose: chooseSnapWindows
				},
				{
					id: 'ask-before-closing-window',
					label: m.ask_before_closing_window(),
					kind: 'check',
					checked: askBeforeClosing,
					onchoose: chooseAskBeforeClosing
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
			id: 'modules',
			label: m.menu_modules(),
			entries: [
				{
					id: 'add-window',
					label: m.menu_add_window(),
					entries:
						modules.length > 0
							? modules.map((module) => ({
									id: module.id,
									label: module.name,
									icon: faPlus,
									onchoose: () => onaddmodule(module)
								}))
							: [{ id: 'none', label: m.no_modules_to_add(), kind: 'info' }]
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

<MenuBar {menus} onopen={() => (offeredClocks = clockDevices)} />
