import { SvelteMap, SvelteSet } from 'svelte/reactivity';
import { commands, type ListedModule_Serialize as ListedModule } from '../lib/bindings';

type Switch = 'enabled' | 'hidden';

/** The list of plugins while it is open. It outlives its dialog, which makes room for any other. */
export class PluginList {
	/** The names of the files in the plugin folder that are not installed. */
	files = $state.raw<string[]>([]);
	/** The modules whose last change was not saved. */
	readonly failed = new SvelteSet<string>();
	/** Where the user was, for when the dialog is back. */
	readonly place: { scrollTop: number; control?: string } = { scrollTop: 0 };
	private readonly changes = new SvelteMap<
		string,
		{ moduleId: string; which: Switch; value: boolean; isDone: boolean }
	>();
	private looks = 0;

	/** What the user chose, from then on until the store has it, and otherwise what the store has. */
	value(moduleId: string, which: Switch, stored: boolean) {
		return this.changes.get(`${which} ${moduleId}`)?.value ?? stored;
	}

	isBusy(moduleId: string, which: Switch) {
		return this.changes.get(`${which} ${moduleId}`)?.isDone === false;
	}

	async change(moduleId: string, which: Switch, value: boolean) {
		const key = `${which} ${moduleId}`;
		const change = { moduleId, which, value };
		this.failed.delete(moduleId);
		this.changes.set(key, { ...change, isDone: false });
		try {
			// The app asks first when this would stop a deck or the stream.
			const isKept = which === 'enabled' && !(await commands.moduleSetEnabled(moduleId, value));
			if (which === 'hidden') await commands.moduleSetHidden(moduleId, value);
			if (isKept) this.changes.delete(key);
			else this.changes.set(key, { ...change, isDone: true });
		} catch (err) {
			console.warn('cannot change the switch of a module', err);
			this.changes.delete(key);
			this.failed.add(moduleId);
		}
	}

	/** Forgets the changes that the store has by now. An answer can be here before the store is. */
	settle(modules: Record<string, ListedModule>) {
		for (const [key, { moduleId, which, value, isDone }] of this.changes) {
			if (isDone && (modules[moduleId]?.[which] ?? value) === value) this.changes.delete(key);
		}
	}

	async lookForFiles() {
		const look = ++this.looks;
		try {
			const files = await commands.pluginFolderFiles();
			if (look === this.looks) this.files = files;
		} catch (err) {
			console.warn('cannot look in the plugin folder', err);
		}
	}
}
