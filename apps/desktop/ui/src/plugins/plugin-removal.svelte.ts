import { commands } from '../lib/bindings';

/** A plugin that the user may remove, and how far that is. */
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
