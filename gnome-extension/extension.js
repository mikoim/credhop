// Shows on the desktop the usage limits left that `credhop tray` writes to
// $XDG_RUNTIME_DIR/credhop/widget.json, and runs `credhop tray --no-icon`.

import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import St from 'gi://St';

import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

Gio._promisify(Gio.File.prototype, 'load_contents_async');
Gio._promisify(Gio.Subprocess.prototype, 'wait_async');

/** The version of widget.json this extension reads. */
const VERSION = 1;
const READ_INTERVAL_SECONDS = 10;
/** Three ticks of the tray: older data means it stopped or is paused. */
const STALE_SECONDS = 180;
/** Check, window, bar, percentage, time until reset. */
const COLUMNS = 5;
const RESTART_SECONDS = 60;
const SIGTERM = 15;
/** What Rust prints before the error that ends credhop. */
const FATAL = 'Error: ';

export default class CredhopWidget extends Extension {
    enable() {
        // Not API for extensions: the group of the wallpapers, below every window.
        const backgrounds = Main.layoutManager._backgroundGroup;
        if (!backgrounds) {
            console.error(`${this.uuid}: this GNOME Shell has no background group to show the widget in`);
            return;
        }
        this._settings = this.getSettings();
        this._file = Gio.File.new_for_path(GLib.build_filenamev(
            [GLib.get_user_runtime_dir(), 'credhop', 'widget.json']));
        this._cancellable = new Gio.Cancellable();
        this._shown = null;
        this._tray = null;
        this._trayError = null;
        this._restartTimer = 0;
        this._logged = null;

        // Covers the work area less the margins, so that the card can sit in a
        // corner of it. Neither is reactive: clicks go to the desktop below.
        this._area = new St.Widget({layout_manager: new Clutter.BinLayout()});
        // Expanding, as BinLayout centers a child that does not.
        this._card = new St.BoxLayout({
            style_class: 'credhop-card',
            orientation: Clutter.Orientation.VERTICAL,
            x_expand: true,
            y_expand: true,
            // Too big a size for the screen cuts the card rather than spills it.
            clip_to_allocation: true,
        });
        this._area.add_child(this._card);
        backgrounds.add_child(this._area);

        const place = () => this._place();
        const restartTray = () => {
            this._stopTray();
            this._startTray();
            this._read();
        };
        this._settings.connectObject(
            'changed::corner', place,
            'changed::margin-x', place,
            'changed::margin-y', place,
            'changed::size', () => this._resize(),
            'changed::run-tray', restartTray,
            'changed::credhop-path', restartTray,
            this);
        Main.layoutManager.connectObject('monitors-changed', () => this._place(), this);
        global.display.connectObject('workareas-changed', () => this._place(), this);
        St.ThemeContext.get_for_stage(global.stage).connectObject(
            'notify::scale-factor', () => this._place(), this);
        this._place();
        this._resize();
        this._startTray();

        this._timer = GLib.timeout_add_seconds(GLib.PRIORITY_DEFAULT, READ_INTERVAL_SECONDS, () => {
            this._read();
            return GLib.SOURCE_CONTINUE;
        });
        this._read();
    }

    disable() {
        if (this._timer)
            GLib.source_remove(this._timer);
        this._timer = 0;
        this._stopTray();
        this._cancellable?.cancel();
        this._settings?.disconnectObject(this);
        Main.layoutManager.disconnectObject(this);
        global.display.disconnectObject(this);
        St.ThemeContext.get_for_stage(global.stage).disconnectObject(this);
        this._area?.destroy();
        this._area = null;
        this._card = null;
        this._settings = null;
        this._file = null;
        this._cancellable = null;
        this._shown = null;
        this._logged = null;
    }

    _place() {
        const layout = Main.layoutManager;
        if (layout.primaryIndex < 0) {
            this._area.hide();
            return;
        }
        const area = layout.getWorkAreaForMonitor(layout.primaryIndex);
        // The stylesheet's pixels are scaled, so the margins are too. They
        // shrink the area rather than set the card's margins, which St
        // resets from the stylesheet whenever it restyles the card.
        const scale = St.ThemeContext.get_for_stage(global.stage).scale_factor;
        const x = Math.min(this._settings.get_int('margin-x') * scale, area.width / 2);
        const y = Math.min(this._settings.get_int('margin-y') * scale, area.height / 2);
        this._area.set_position(area.x + x, area.y + y);
        this._area.set_size(area.width - 2 * x, area.height - 2 * y);
        this._area.show();

        const corner = this._settings.get_string('corner');
        this._card.x_align = corner.endsWith('left') ? Clutter.ActorAlign.START : Clutter.ActorAlign.END;
        this._card.y_align = corner.startsWith('top') ? Clutter.ActorAlign.START : Clutter.ActorAlign.END;
    }

    _resize() {
        // The stylesheet sizes everything in em, so all of it follows.
        this._card.style = `font-size: ${this._settings.get_int('size')}%;`;
    }

    _startTray() {
        if (!this._settings.get_boolean('run-tray'))
            return;
        let proc;
        try {
            proc = Gio.Subprocess.new(
                [this._settings.get_string('credhop-path'), 'tray', '--no-icon'],
                Gio.SubprocessFlags.STDERR_PIPE);
        } catch (e) {
            this._trayStopped(`Cannot start credhop tray: ${e.message}`, true);
            return;
        }
        this._tray = proc;
        this._trayError = null;
        this._watchTray(proc);
    }

    async _watchTray(proc) {
        const cancellable = this._cancellable;
        const stderr = new Gio.DataInputStream({base_stream: proc.get_stderr_pipe(), close_base_stream: true});
        let fatal = null;
        try {
            for (;;) {
                const line = await readLine(stderr, cancellable);
                if (line === null)
                    break;
                if (line)
                    this._log(`credhop tray: ${line}`);
                if (line.startsWith(FATAL))
                    fatal = line.slice(FATAL.length);
            }
            await proc.wait_async(cancellable);
        } catch (e) {
            if (!e.matches?.(Gio.IOErrorEnum, Gio.IOErrorEnum.CANCELLED))
                console.error(e);
            return;
        }
        // Stopped by _stopTray().
        if (this._tray !== proc)
            return;
        this._tray = null;
        const reason = fatal ??
            (proc.get_if_signaled() ? `killed by signal ${proc.get_term_sig()}` : `exit status ${proc.get_exit_status()}`);
        this._trayStopped(`credhop tray stopped: ${reason}`, fatal === null);
    }

    /**
     * Shows `message` while credhop tray writes nothing, and starts it again in a minute.
     *
     * @param {string} message - what happened
     * @param {boolean} log - whether to log it: what credhop printed is logged already
     */
    _trayStopped(message, log) {
        this._trayError = message;
        if (log)
            this._log(message);
        this._restartTimer = GLib.timeout_add_seconds(GLib.PRIORITY_DEFAULT, RESTART_SECONDS, () => {
            this._restartTimer = 0;
            this._startTray();
            this._read();
            return GLib.SOURCE_REMOVE;
        });
        this._read();
    }

    _stopTray() {
        if (this._restartTimer)
            GLib.source_remove(this._restartTimer);
        this._restartTimer = 0;
        this._trayError = null;
        const proc = this._tray;
        this._tray = null;
        proc?.send_signal(SIGTERM);
    }

    /**
     * Logs `message` to the journal unless it repeats the one before, as a
     * credhop tray that fails at once does every minute.
     *
     * @param {string} message - the message
     */
    _log(message) {
        if (message === this._logged)
            return;
        this._logged = message;
        console.warn(`${this.uuid}: ${message}`);
    }

    /** What to show while widget.json does not exist. */
    _absent() {
        if (this._tray)
            return 'Waiting for credhop tray';
        return this._trayError ?? 'credhop tray is not running';
    }

    async _read() {
        const file = this._file;
        let view;
        try {
            const [bytes] = await file.load_contents_async(this._cancellable);
            view = parse(new TextDecoder().decode(bytes), Date.now() / 1000);
        } catch (e) {
            view = e.matches?.(Gio.IOErrorEnum, Gio.IOErrorEnum.NOT_FOUND)
                ? {message: this._absent()}
                : {message: `Cannot read ${file.get_path()}: ${e.message}`};
        }
        // Disabled while reading.
        if (!this._card)
            return;
        const key = JSON.stringify(view);
        if (key === this._shown)
            return;
        this._shown = key;
        this._card.destroy_all_children();
        this._card.add_child(view.message ? label(view.message, 'credhop-dim') : grid(view));
    }
}

/**
 * What to show for the content of widget.json, read at `now` (Unix seconds).
 *
 * @param {string} text - the content of the file
 * @param {number} now - the time in Unix seconds
 * @returns {object} `{message}`, or `{items, writtenAt, stale}`
 */
function parse(text, now) {
    let data;
    try {
        data = JSON.parse(text);
    } catch (e) {
        return {message: `Invalid widget.json: ${e.message}`};
    }
    if (data?.version !== VERSION)
        return {message: `Unsupported widget.json version ${data?.version}; install the widget of the same credhop version`};
    if (!Array.isArray(data.items) || !Number.isInteger(data.written_at))
        return {message: 'Invalid widget.json: no items or written_at'};
    return {items: data.items, writtenAt: data.written_at, stale: now - data.written_at > STALE_SECONDS};
}

/**
 * The tray's menu, its limits lined up in columns.
 *
 * @param {object} view - what parse() returned
 * @returns {St.Widget}
 */
function grid({items, writtenAt, stale}) {
    const layout = new Clutter.GridLayout({orientation: Clutter.Orientation.VERTICAL});
    const widget = new St.Widget({style_class: 'credhop-grid', layout_manager: layout});
    layout.hookup_style(widget);
    let row = 0;
    const add = (actor, column, width = COLUMNS - column) => layout.attach(actor, column, row, width, 1);
    // Notes and problems under an account are indented like its limits.
    let underAccount = false;
    const nested = text => underAccount
        ? add(label(text, 'credhop-dim credhop-nested'), 1)
        : add(label(text, 'credhop-dim'), 0);
    for (const item of items) {
        switch (item.kind) {
        case 'heading':
            underAccount = false;
            add(label(item.text, 'credhop-heading'), 0);
            break;
        case 'account':
            underAccount = true;
            add(label(item.live ? '✓' : ''), 0, 1);
            add(label(item.text), 1);
            break;
        case 'limit':
            add(label(item.window, 'credhop-window'), 1, 1);
            add(bar(item.left, item.level), 2, 1);
            add(label(`${item.left}%`, 'credhop-percent', {x_align: Clutter.ActorAlign.END}), 3, 1);
            add(label(item.resets_in ?? '', 'credhop-dim'), 4, 1);
            break;
        case 'note':
            nested(item.text);
            break;
        case 'problem':
            for (const line of item.lines.slice(0, -1)) {
                nested(line);
                row++;
            }
            nested(item.lines.at(-1) ?? '');
            break;
        case 'separator':
            underAccount = false;
            add(new St.Widget({style_class: 'credhop-separator', y_align: Clutter.ActorAlign.CENTER}), 0);
            break;
        case 'status':
            add(label(stale ? `Not updated since ${clock(writtenAt)}` : item.text, 'credhop-dim',
                {x_align: Clutter.ActorAlign.END}), 0);
            break;
        default:
            continue;
        }
        row++;
    }
    if (stale)
        widget.opacity = 128;
    return widget;
}

/**
 * @param {string} text - the text
 * @param {string} styleClass - its style classes
 * @param {object} props - more properties of the label
 * @returns {St.Label}
 */
function label(text, styleClass = '', props = {}) {
    return new St.Label({text, style_class: styleClass, y_align: Clutter.ActorAlign.CENTER, ...props});
}

/**
 * A track with a fill of `left` percent in the color of `level`.
 *
 * @param {number} left - the percentage left
 * @param {string} level - low, medium or high
 * @returns {St.Widget}
 */
function bar(left, level) {
    const track = new St.Widget({
        style_class: 'credhop-bar',
        layout_manager: new Clutter.BinLayout(),
        y_align: Clutter.ActorAlign.CENTER,
    });
    const fill = new St.Widget({style_class: `credhop-fill credhop-${level}`, x_expand: true, y_expand: true});
    // Scaled rather than sized: it needs no layout pass once the track has its width.
    fill.set_pivot_point(0, 0.5);
    fill.scale_x = Math.min(Math.max(left, 0), 100) / 100;
    track.add_child(fill);
    return track;
}

/**
 * The next line of `stream`, or null at its end.
 *
 * Not promisified, as GNOME Shell promisifies read_line_async already, to
 * return bytes.
 *
 * @param {Gio.DataInputStream} stream - the stream
 * @param {Gio.Cancellable} cancellable - cancels the read
 * @returns {Promise<string|null>}
 */
function readLine(stream, cancellable) {
    return new Promise((resolve, reject) => {
        stream.read_line_async(GLib.PRIORITY_DEFAULT, cancellable, (source, result) => {
            try {
                resolve(source.read_line_finish_utf8(result)[0]);
            } catch (e) {
                reject(e);
            }
        });
    });
}

/**
 * `14:05`, with the date before it when it is not today.
 *
 * @param {number} unixSeconds - the time
 * @returns {string}
 */
function clock(unixSeconds) {
    const time = GLib.DateTime.new_from_unix_local(unixSeconds);
    const now = GLib.DateTime.new_now_local();
    const today = time.get_year() === now.get_year() && time.get_day_of_year() === now.get_day_of_year();
    return time.format(today ? '%H:%M' : '%Y-%m-%d %H:%M');
}
