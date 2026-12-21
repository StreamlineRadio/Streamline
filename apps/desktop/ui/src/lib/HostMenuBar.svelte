<script lang="ts">
	import { m } from '../paraglide/messages.js';
	import { commands } from './bindings';
	import MenuBar, { type Menu } from './MenuBar.svelte';

	let { version }: { version: string } = $props();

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

	const menus = $derived<Menu[]>([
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
