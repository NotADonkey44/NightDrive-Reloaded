using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Text;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Media;

// The Controls page: a real key-rebinding surface for larp's `controls.ini`.
//
// larp accepts a fixed vocabulary of key names; this file mirrors
// crates/larp-hle/src/modules/gameinput/mouse.rs::parse_vk so the launcher can
// never write a name the runtime would reject. Anything the table below does not
// recognise is written as a `0xNN` virtual-key code, which larp also accepts.
internal sealed class KeyBindings {
    // ---------------------------------------------------------------- vocabulary

    // One editable action. `Key` is the controls.ini name; `Pad` describes the
    // controller button it emits in the game's Default layout.
    internal sealed class Action {
        internal readonly string Group, Key, Label, About, Pad;
        internal Action(string group,string key,string label,string about,string pad) {
            Group=group;Key=key;Label=label;About=about;Pad=pad;
        }
    }

    internal static readonly string[] Groups = {
        "On foot", "Vehicles", "Camera & menus", "Weapons & puzzles", "Aircraft"
    };

    // Mirrors the 40 ControlMeta entries larp exposes in F10, plus the profile keys.
    internal static readonly Action[] Actions = {
        new Action("On foot","move_up","Move forward","Walk or run forward. In a vehicle this is the gas while Keyboard driving is on.","Left stick"),
        new Action("On foot","move_down","Move backward","Walk backward. In a vehicle this is the brake while Keyboard driving is on.","Left stick"),
        new Action("On foot","move_left","Move left","Step left on foot, steer left in a vehicle.","Left stick"),
        new Action("On foot","move_right","Move right","Step right on foot, steer right in a vehicle.","Left stick"),
        new Action("On foot","sprint","Jump / Confirm","Jump on foot, confirm in menus, handbrake at the wheel.","A"),
        new Action("On foot","jump","Melee","Melee on foot and other contextual actions.","X"),
        new Action("On foot","reload","Crouch / Back","Crouch on foot, go back in menus.","B"),
        new Action("On foot","crouch","Sprint / Horn","Run while held on foot; the horn at the wheel. Classic PC puts sprint here.","Left stick click"),
        new Action("On foot","confirm","Confirm (menu)","Accept a choice in menus and dialogs.","A"),
        new Action("On foot","cancel","Cancel (menu)","Back out of a menu or dialog.","B"),
        new Action("On foot","enter_vehicle","Enter / Hijack","Enter, hijack and leave vehicles.","Y"),
        new Action("On foot","interact","Interact","Context action such as picking up or using.","D-pad right"),
        new Action("On foot","walk","Walk (hold)","Hold to walk slowly instead of running.","—"),
        new Action("On foot","cover","Cover / Next inventory","Take cover, or switch inventory panels while the weapon wheel is held.","RB"),
        new Action("On foot","look_behind","Look behind","Snap the camera behind you while held.","Right stick click"),
        new Action("On foot","focus","Focus / Special","The character's special ability.","Left + right stick click"),

        new Action("Vehicles","horn","Horn","Sound the horn while driving.","Left stick click"),
        new Action("Vehicles","radio_wheel","Radio / vehicle menu","Open the radio or vehicle menu.","D-pad left"),
        new Action("Vehicles","headlights","Headlights","Toggle the vehicle headlights.","X"),
        new Action("Vehicles","handbrake","Handbrake","Handbrake at the wheel.","A"),
        new Action("Vehicles","aim_key","Aim / Brake (key)","Keys that press the left trigger. Mouse buttons still aim unless rebound.","LT"),
        new Action("Vehicles","shoot_key","Shoot / Gas (key)","Keys that press the right trigger. Mouse buttons still shoot unless rebound.","RT"),

        new Action("Camera & menus","weapon_wheel","Weapon wheel","Hold to open the weapon and item wheel.","LB"),
        new Action("Camera & menus","right_stick_mouse","Mouse to right stick","Hold to drive the camera stick with the mouse.","—"),
        new Action("Camera & menus","menu","Pause / Menu","Open the pause menu.","Start"),
        new Action("Camera & menus","pause","Pause (key)","An additional key that opens the pause menu.","Start"),
        new Action("Camera & menus","map","Map","Open the map.","D-pad up"),
        new Action("Camera & menus","view","Camera / View","Switch the camera or open the view.","Back"),
        new Action("Camera & menus","dpad_up","D-pad up","Up on the D-pad, and the phone by default.","D-pad up"),
        new Action("Camera & menus","dpad_down","D-pad down","Down on the D-pad.","D-pad down"),
        new Action("Camera & menus","dpad_left","D-pad left","Left on the D-pad.","D-pad left"),
        new Action("Camera & menus","dpad_right","D-pad right","Right on the D-pad.","D-pad right"),

        new Action("Weapons & puzzles","left_stick_drag","Puzzle drag: left stick","Hold and move the mouse to place the left stick in a puzzle.","Left stick"),
        new Action("Weapons & puzzles","right_stick_drag","Puzzle drag: right stick","Hold and move the mouse to place the right stick in a puzzle.","Right stick"),

        new Action("Aircraft","flight_throttle_up","Throttle up / Climb","More throttle, or climb, in the pilot seat.","RT"),
        new Action("Aircraft","flight_throttle_down","Throttle down / Descend","Less throttle, or descend, in the pilot seat.","LT"),
        new Action("Aircraft","flight_yaw_left","Yaw left","Yaw the aircraft left.","X"),
        new Action("Aircraft","flight_yaw_right","Yaw right","Yaw the aircraft right.","B"),
        new Action("Aircraft","flight_pitch_down","Nose down","Pitch the nose down.","Left stick"),
        new Action("Aircraft","flight_pitch_up","Nose up","Pitch the nose up.","Left stick"),
        new Action("Aircraft","flight_roll_left","Roll left","Roll the aircraft left.","Left stick"),
        new Action("Aircraft","flight_roll_right","Roll right","Roll the aircraft right.","Left stick"),
        new Action("Aircraft","flight_fire","Fire","Fire the aircraft's weapons.","RB"),
        new Action("Aircraft","flight_gear","Landing gear","Raise or lower the landing gear.","Left stick click"),
    };

    // The Classic PC preset, verbatim from larp's CLASSIC_PRESET.
    internal static readonly Dictionary<string,string> Classic = new Dictionary<string,string>(StringComparer.OrdinalIgnoreCase) {
        {"move_up","W"},{"move_down","S"},{"move_left","A"},{"move_right","D"},{"walk","G"},
        {"sprint","SPACE"},{"jump","B"},{"crouch","SHIFT"},{"reload","CTRL"},
        {"enter_vehicle","F, E"},{"interact","none"},{"weapon_wheel","TAB"},{"cover","Q, MOUSE3"},
        {"look_behind","C"},{"focus","CAPSLOCK"},{"confirm","ENTER"},{"cancel","BACKSPACE"},
        {"view","V, M"},{"menu","ESC"},{"pause","P"},{"map","none"},{"dpad_up","UP, T"},
        {"dpad_down","DOWN"},{"dpad_left","LEFT"},{"dpad_right","RIGHT"},{"aim_key","Z"},
        {"shoot_key","X"},{"handbrake","SPACE"},{"right_stick_mouse","ALT"},{"horn","G"},
        {"radio_wheel","Q"},{"headlights","H"},{"left_stick_drag","MOUSE4"},{"right_stick_drag","R, MOUSE5"},
        {"flight_throttle_up","NUMADD"},{"flight_throttle_down","NUMSUBTRACT"},
        {"flight_yaw_left","Q, NUM7"},{"flight_yaw_right","E, NUM9"},
        {"flight_pitch_down","W, NUM8"},{"flight_pitch_up","S, NUM5"},
        {"flight_roll_left","A, NUM4"},{"flight_roll_right","D, NUM6"},
        {"flight_fire","SPACE, NUM0"},{"flight_gear","G"},
    };

    // Mouse buttons live in the same virtual-key space as keys, so one binding
    // slot covers both. larp maps Mouse1..Mouse5 to 0x01,0x02,0x04,0x05,0x06.
    internal static readonly Dictionary<int,string> VkToName = new Dictionary<int,string> {
        {0x01,"Mouse1"},{0x02,"Mouse2"},{0x04,"Mouse3"},{0x05,"Mouse4"},{0x06,"Mouse5"},
        {0x08,"Backspace"},{0x09,"Tab"},{0x0D,"Enter"},{0x10,"Shift"},{0x11,"Ctrl"},
        {0x12,"Alt"},{0x13,"Pause"},{0x14,"CapsLock"},{0x1B,"Esc"},{0x20,"Space"},
        {0x21,"PageUp"},{0x22,"PageDown"},{0x23,"End"},{0x24,"Home"},
        {0x25,"Left"},{0x26,"Up"},{0x27,"Right"},{0x28,"Down"},
        {0x2D,"Insert"},{0x2E,"Delete"},{0x5B,"LWin"},{0x5C,"RWin"},{0x5D,"Menu"},
        {0x6A,"NumMultiply"},{0x6B,"NumAdd"},{0x6D,"NumSubtract"},{0x6E,"NumDecimal"},{0x6F,"NumDivide"},
        {0x90,"NumLock"},{0x91,"ScrollLock"},
        {0xBA,"Semicolon"},{0xBB,"Equals"},{0xBC,"Comma"},{0xBD,"Minus"},{0xBE,"Period"},
        {0xBF,"Slash"},{0xC0,"Grave"},{0xDB,"LBracket"},{0xDC,"Backslash"},{0xDD,"RBracket"},{0xDE,"Quote"},
    };
    static readonly Dictionary<string,int> NameToVk = BuildNameToVk();
    // csc in this build is C# 5, which has no local functions, so the alias
    // table is built by this small helper instead.
    static void Alias(Dictionary<string,int> map,int vk,params string[] names) {
        foreach(var name in names)map[name.ToUpperInvariant()]=vk;
    }
    static Dictionary<string,int> BuildNameToVk() {
        var map=new Dictionary<string,int>(StringComparer.OrdinalIgnoreCase);
        // VkToName holds display spellings ("Mouse1"), but IsKnownName and Parse
        // uppercase before matching the way larp's parse_vk does, so seed the
        // upper-case form. Alias() below uppercases too.
        foreach(var pair in VkToName)map[pair.Value.ToUpperInvariant()]=pair.Key;
        // Every alias larp's parse_vk accepts, so a hand-written or F10-saved file
        // reads back exactly. Writing still uses the canonical ToIni spelling.
        Alias(map,0x01,"LMB","LEFTMOUSE");        Alias(map,0x02,"RMB","RIGHTMOUSE");
        Alias(map,0x04,"MMB");                    Alias(map,0x05,"XBUTTON1");  Alias(map,0x06,"XBUTTON2");
        Alias(map,0x20,"SPACEBAR");               Alias(map,0xA0,"L","LSHIFT","LEFT_SHIFT","LEFTSHIFT");
        Alias(map,0xA1,"R","RSHIFT","RIGHT_SHIFT","RIGHTSHIFT");
        Alias(map,0x11,"CTRL","CONTROL");         Alias(map,0xA2,"LC","LCTRL","LCONTROL","LEFT_CTRL","LEFTCTRL");
        Alias(map,0xA3,"RC","RCTRL","RCONTROL","RIGHT_CTRL","RIGHTCTRL"); Alias(map,0x12,"MENU");
        Alias(map,0xA4,"LA","LALT","LMENU","LEFT_ALT","LEFTALT");          Alias(map,0xA5,"RA","RALT","RMENU","RIGHT_ALT","RIGHTALT");
        Alias(map,0x0D,"RETURN");                 Alias(map,0x1B,"ESCAPE");    Alias(map,0x08,"BACK");
        Alias(map,0x26,"ARROW_UP");               Alias(map,0x28,"ARROW_DOWN");
        Alias(map,0x25,"ARROW_LEFT");             Alias(map,0x27,"ARROW_RIGHT");
        Alias(map,0x14,"CAPS");                   Alias(map,0x2D,"INS");       Alias(map,0x2E,"DEL");
        Alias(map,0x21,"PGUP");                   Alias(map,0x22,"PGDN");
        Alias(map,0x6A,"NUMPADMULTIPLY","NUM*");  Alias(map,0x6B,"NUMPADADD","NUMPLUS","NUM+");
        Alias(map,0x6D,"NUMPADSUBTRACT","NUMMINUS","NUM-");
        Alias(map,0x6E,"NUMPADDECIMAL","NUM.");   Alias(map,0x6F,"NUMPADDIVIDE","NUM/");
        Alias(map,0xBD,"-");  Alias(map,0xBB,"PLUS","=");  Alias(map,0xBC,",");  Alias(map,0xBE,"DOT",".");
        Alias(map,0xBF,"/");  Alias(map,0xBA,";");         Alias(map,0xDB,"[");   Alias(map,0xDD,"]");
        Alias(map,0xDC,"BACKSLASH","\\"); Alias(map,0xC0,"TILDE","`"); Alias(map,0xDE,"QUOTE","'");
        // Function keys and numpad digits are generated, not listed in VkToName,
        // so they have to be registered here or they would read back as null.
        for(int i=1;i<=12;i++) map["F"+i]=0x70+i-1;
        for(int i=0;i<10;i++) { map["Num"+i]=0x60+i; map["Numpad"+i]=0x60+i; }
        return map;
    }

    // ---------------------------------------------------------------- key names

    // Whether larp's parse_vk would accept this name, so we never write a dead binding.
    internal static bool IsKnownName(string name) {
        if(string.IsNullOrWhiteSpace(name))return false;
        var text=name.Trim();
        if(text.Length==1&&char.IsLetterOrDigit(text[0]))return true;
        if(text.StartsWith("0x",StringComparison.OrdinalIgnoreCase)&&text.Length==4) {
            int code;
            if(int.TryParse(text.Substring(2),NumberStyles.HexNumber,CultureInfo.InvariantCulture,out code)&&code>=0&&code<=0xFF)return true;
        }
        return NameToVk.ContainsKey(text);
    }

    // A stable, human-facing name for a virtual-key code.
    internal static string DisplayName(int vk) {
        if(vk>='A'&&vk<='Z')return ((char)vk).ToString();
        if(vk>='0'&&vk<='9')return ((char)vk).ToString();
        if(vk>=0x70&&vk<=0x7B)return "F"+(vk-0x70+1);
        if(vk>=0x60&&vk<=0x69)return "Num"+(vk-0x60);
        string name;
        if(VkToName.TryGetValue(vk,out name))return name;
        return "0x"+vk.ToString("X2",CultureInfo.InvariantCulture);
    }

    // What gets written to controls.ini for a captured key.
    internal static string ToIni(int vk) {
        // larp normalises left/right modifiers to the generic name on save, so we
        // write the generic form too and avoid a surprise rewrite later.
        switch(vk) {
            case 0xA0: case 0xA1: vk=0x10; break;
            case 0xA2: case 0xA3: vk=0x11; break;
            case 0xA4: case 0xA5: vk=0x12; break;
        }
        if(vk>='A'&&vk<='Z')return ((char)vk).ToString();
        if(vk>='0'&&vk<='9')return ((char)vk).ToString();
        if(vk>=0x70&&vk<=0x7B)return "F"+(vk-0x70+1);
        if(vk>=0x60&&vk<=0x69)return "NUM"+(vk-0x60);
        switch(vk) {
            case 0x01: return "MOUSE1"; case 0x02: return "MOUSE2"; case 0x04: return "MOUSE3";
            case 0x05: return "MOUSE4"; case 0x06: return "MOUSE5";
            case 0x08: return "BACKSPACE"; case 0x09: return "TAB"; case 0x0D: return "ENTER";
            case 0x10: return "SHIFT"; case 0x11: return "CTRL"; case 0x12: return "ALT";
            case 0x13: return "PAUSE"; case 0x14: return "CAPSLOCK"; case 0x1B: return "ESC";
            case 0x20: return "SPACE"; case 0x21: return "PAGEUP"; case 0x22: return "PAGEDOWN";
            case 0x23: return "END"; case 0x24: return "HOME";
            case 0x25: return "LEFT"; case 0x26: return "UP"; case 0x27: return "RIGHT"; case 0x28: return "DOWN";
            case 0x2D: return "INSERT"; case 0x2E: return "DELETE";
            case 0x5B: return "LWIN"; case 0x5C: return "RWIN"; case 0x5D: return "MENU";
            case 0x6A: return "NUMMULTIPLY"; case 0x6B: return "NUMADD";
            case 0x6D: return "NUMSUBTRACT"; case 0x6E: return "NUMDECIMAL"; case 0x6F: return "NUMDIVIDE";
            case 0x90: return "NUMLOCK"; case 0x91: return "SCROLLLOCK";
            case 0xBA: return "SEMICOLON"; case 0xBB: return "EQUALS"; case 0xBC: return "COMMA";
            case 0xBD: return "MINUS"; case 0xBE: return "PERIOD"; case 0xBF: return "SLASH";
            case 0xC0: return "GRAVE"; case 0xDB: return "LBRACKET"; case 0xDC: return "BACKSLASH";
            case 0xDD: return "RBRACKET"; case 0xDE: return "QUOTE";
        }
        return "0x"+vk.ToString("X2",CultureInfo.InvariantCulture);
    }

    // Parse one stored token back to a virtual-key code, or null when unbound.
    internal static int? Parse(string token) {
        if(string.IsNullOrWhiteSpace(token))return null;
        var text=token.Trim();
        if(text.Equals("none",StringComparison.OrdinalIgnoreCase))return null;
        if(text.Length==1&&char.IsLetterOrDigit(text[0]))return char.ToUpperInvariant(text[0]);
        int vk;
        if(NameToVk.TryGetValue(text,out vk))return vk;
        if(text.StartsWith("0x",StringComparison.OrdinalIgnoreCase)&&text.Length==4) {
            int code;
            if(int.TryParse(text.Substring(2),NumberStyles.HexNumber,CultureInfo.InvariantCulture,out code))return code;
        }
        return null;
    }

    // A readable label for a whole binding list ("W", "F or E", "Unbound").
    internal static string Describe(string stored) {
        if(string.IsNullOrWhiteSpace(stored))return "Unbound";
        var parts=stored.Split(new[]{',',';'},StringSplitOptions.RemoveEmptyEntries)
            .Select(p=>p.Trim()).Where(p=>p.Length>0&&!p.Equals("none",StringComparison.OrdinalIgnoreCase))
            .ToList();
        if(parts.Count==0)return "Unbound";
        var names=new List<string>();
        foreach(var part in parts) {
            var vk=Parse(part);
            names.Add(vk.HasValue?DisplayName(vk.Value):part);
        }
        return string.Join(" or ",names);
    }

    // ---------------------------------------------------------------- ini reading

    // controls.ini is key = value with ';' or '#' comments, like larp's parser.
    internal static Dictionary<string,string> Read(string path) {
        var map=new Dictionary<string,string>(StringComparer.OrdinalIgnoreCase);
        if(!File.Exists(path))return map;
        foreach(var raw in File.ReadAllLines(path)) {
            var line=raw.TrimStart('\uFEFF');
            var code=line.Split(';','#')[0].Trim();
            if(code.Length==0||code.StartsWith("[",StringComparison.Ordinal))continue;
            int eq=code.IndexOf('=');
            if(eq<0)continue;
            map[code.Substring(0,eq).Trim()]=code.Substring(eq+1).Trim();
        }
        return map;
    }

    // Effective bindings: the active preset, overlaid with whatever the file says.
    internal static Dictionary<string,string> Effective(Dictionary<string,string> stored) {
        var profile=ProfileOf(stored);
        var result=new Dictionary<string,string>(StringComparer.OrdinalIgnoreCase);
        if(profile.Equals("classic",StringComparison.OrdinalIgnoreCase))
            foreach(var pair in Classic)result[pair.Key]=pair.Value;
        foreach(var pair in stored)
            if(!IsSettingKey(pair.Key)&&!pair.Key.Equals("profile",StringComparison.OrdinalIgnoreCase))
                result[pair.Key]=pair.Value;
        return result;
    }

    internal static string ProfileOf(Dictionary<string,string> stored) {
        string profile;
        return stored.TryGetValue("profile",out profile)&&profile.Length>0?profile.Trim().ToLowerInvariant():"classic";
    }

    // Keys in controls.ini that configure behaviour rather than bind a button.
    // `profile` is deliberately excluded: editing a binding has to be able to
    // write `profile = custom`, or larp keeps treating the file as the preset
    // and the person's changes do not stick.
    internal static bool IsSettingKey(string key) {
        switch(key.ToLowerInvariant()) {
            case "profile":
                return false;
            case "sensitivity": case "invert_y": case "wheel_invert":
            case "vehicle_auto_center": case "keyboard_driving": case "walk_scale":
            case "lmb_melee": case "ads_sensitivity": case "stick_drag_range": case "flight_mouse":
                return true;
        }
        return false;
    }

    // ---------------------------------------------------------------- writing

    // Rewrite only the binding lines, keeping comments, sections and settings
    // that we do not own. This is what makes a launcher edit non-destructive.
    internal static string Merge(string original, IDictionary<string,string> bindings) {
        string eol=original!=null&&original.Contains("\r\n")?"\r\n":"\n";
        var written=new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        var lines=new List<string>();
        bool hadText=!string.IsNullOrEmpty(original);

        if(hadText) {
            foreach(var raw in original.Replace("\r\n","\n").Split('\n')) {
                var code=raw.Split(';','#')[0].Trim();
                string key=null;
                if(code.Length>0&&!code.StartsWith("[",StringComparison.Ordinal)) {
                    int eq=code.IndexOf('=');
                    if(eq>0)key=code.Substring(0,eq).Trim();
                }
                if(key!=null&&bindings.ContainsKey(key)&&!IsSettingKey(key)) {
                    // Replace the first occurrence in place, drop duplicates.
                    if(written.Contains(key))continue;
                    lines.Add(key+" = "+bindings[key]);
                    written.Add(key);
                    continue;
                }
                lines.Add(raw);
            }
        } else {
            lines.Add("; Written by the Night Drive Launcher. F10 \u2192 Controls edits these in the title.");
            lines.Add("profile = custom");
        }

        // Anything the file did not already mention gets appended, grouped.
        var missing=bindings.Keys.Where(k=>!written.Contains(k)&&!IsSettingKey(k)).ToList();
        if(missing.Count>0) {
            foreach(var group in Groups) {
                var keys=Actions.Where(a=>a.Group==group).Select(a=>a.Key).Where(missing.Contains).ToList();
                if(keys.Count==0)continue;
                lines.Add("");
                lines.Add("; "+group);
                foreach(var key in keys)lines.Add(key+" = "+bindings[key]);
            }
            var leftovers=missing.Where(k=>!Actions.Any(a=>a.Key==k).Equals(false)).ToList();
            var extra=missing.Where(k=>!Actions.Any(a=>a.Key==k)).ToList();
            if(extra.Count>0) {
                lines.Add("");
                lines.Add("; Other");
                foreach(var key in extra)lines.Add(key+" = "+bindings[key]);
            }
        }
        return string.Join(eol,lines)+eol;
    }
}
