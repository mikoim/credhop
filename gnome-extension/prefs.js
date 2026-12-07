import Adw from 'gi://Adw';
import Gio from 'gi://Gio';
import Gtk from 'gi://Gtk';

import {ExtensionPreferences} from 'resource:///org/gnome/Shell/Extensions/js/extensions/prefs.js';

const CORNERS = [
    ['top-left', 'Top left'],
    ['top-right', 'Top right'],
    ['bottom-left', 'Bottom left'],
    ['bottom-right', 'Bottom right'],
];

export default class CredhopPreferences extends ExtensionPreferences {
    fillPreferencesWindow(window) {
        const settings = this.getSettings();
        // Kept with the window, which outlives this call.
        window._settings = settings;

        const corner = new Adw.ComboRow({
            title: 'Corner',
            model: Gtk.StringList.new(CORNERS.map(([, name]) => name)),
        });
        corner.selected = Math.max(0, CORNERS.findIndex(([id]) => id === settings.get_string('corner')));
        corner.connect('notify::selected', () => settings.set_string('corner', CORNERS[corner.selected][0]));

        const marginX = Adw.SpinRow.new_with_range(0, 2000, 1);
        marginX.title = 'Horizontal margin';
        marginX.subtitle = 'Pixels from the left or right edge';
        settings.bind('margin-x', marginX, 'value', Gio.SettingsBindFlags.DEFAULT);

        const marginY = Adw.SpinRow.new_with_range(0, 2000, 1);
        marginY.title = 'Vertical margin';
        marginY.subtitle = 'Pixels from the top or bottom edge';
        settings.bind('margin-y', marginY, 'value', Gio.SettingsBindFlags.DEFAULT);

        const group = new Adw.PreferencesGroup({
            title: 'Position',
            description: 'On the primary monitor, inside the area the top bar leaves',
        });
        group.add(corner);
        group.add(marginX);
        group.add(marginY);

        const size = Adw.SpinRow.new_with_range(50, 300, 10);
        size.title = 'Text size';
        size.subtitle = 'Percent of the desktop’s; the bars and spacing grow with it';
        settings.bind('size', size, 'value', Gio.SettingsBindFlags.DEFAULT);
        const look = new Adw.PreferencesGroup({title: 'Appearance'});
        look.add(size);

        const runTray = new Adw.SwitchRow({
            title: 'Run credhop tray',
            subtitle: 'Without its icon, while the widget is on. Turn off to run credhop tray yourself',
        });
        settings.bind('run-tray', runTray, 'active', Gio.SettingsBindFlags.DEFAULT);
        // Applied, not bound: every change starts credhop tray again.
        const program = new Adw.EntryRow({
            title: 'credhop program',
            text: settings.get_string('credhop-path'),
            show_apply_button: true,
        });
        program.connect('apply', () => settings.set_string('credhop-path', program.text));
        settings.bind('run-tray', program, 'sensitive', Gio.SettingsBindFlags.GET);
        const tray = new Adw.PreferencesGroup({
            title: 'credhop tray',
            description: 'Give the full path to credhop if it is not on the PATH of GNOME Shell',
        });
        tray.add(runTray);
        tray.add(program);

        const page = new Adw.PreferencesPage();
        page.add(group);
        page.add(look);
        page.add(tray);
        window.add(page);
    }
}
