import { commands } from '../lib/bindings';

/** A plugin that the user may remove. It outlives the window that asks, which makes room for a
question of the app. */
export class PluginRemoval {
	step = $state<'asking' | 'removing' | 'failed'>('asking');
	keepsData = $state(true);

	constructor(
		readonly moduleId: string,
		readonly name: string,
		private readonly onremoved: (keepsData: boolean) => void
	) {}

	async remove() {
		if (this.step === 'removing') return;
		this.step = 'removing';
		try {
			await commands.pluginRemove(this.moduleId, this.keepsData);
		} catch (err) {
			console.warn('cannot remove the plugin', err);
			this.step = 'failed';
			return;
		}
		this.onremoved(this.keepsData);
	}
}
