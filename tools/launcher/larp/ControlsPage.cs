using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Media;

// The Controls page: rebind larp's keyboard and mouse actions the way a game's
// own options screen would. Bindings are stored per action as a list of virtual
// key codes and written to the session's controls.ini, which Play already passes
// to the runtime through LARP_CONTROLS_INI.
internal sealed class ControlsPage {
    const string Unbound = "none";

    readonly Window view;
    readonly Func<string> sessionOf;
    readonly Func<IDisposable> leaseOf;
    readonly Action<string> activity;

    readonly Dictionary<string,List<int?>> slots = new Dictionary<string,List<int?>>(StringComparer.OrdinalIgnoreCase);
    readonly Dictionary<string,WrapPanel> capRows = new Dictionary<string,WrapPanel>(StringComparer.OrdinalIgnoreCase);
    readonly Dictionary<string,List<Cap>> capSets = new Dictionary<string,List<Cap>>(StringComparer.OrdinalIgnoreCase);
    readonly Dictionary<string,Cap> capByTag = new Dictionary<string,Cap>(StringComparer.Ordinal);
    readonly HashSet<string> touched = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
    readonly TextBlock status;
    readonly TextBlock presetNote;

    string profile = "classic";
    string action;
    int slot = -1;
    Cap activeCap;

    // One keycap: the outer base gives the lip, the inner face carries the legend.
    sealed class Cap {
        internal Border Root, Face;
        internal TextBlock Text;
        internal string Tag;
    }

    // ---------------------------------------------------------------- palette

    static readonly Brush Ink = Frozen(Color.FromRgb(0xEA,0xF3,0xF4));
    static readonly Brush Warn = Frozen(Color.FromRgb(0xFF,0x7A,0x5C));
    static readonly Brush Sea = Frozen(Color.FromRgb(0x3F,0xCB,0xB8));
    static readonly Brush CapBase = Frozen(Color.FromRgb(0x06,0x10,0x15));
    static readonly Brush CapHover = Frozen(Color.FromRgb(0x3B,0x63,0x73));
    static readonly Brush FaceRest = Gradient(Color.FromRgb(0x1C,0x30,0x3B),Color.FromRgb(0x12,0x21,0x29));
    static readonly Brush FaceUnbound = Gradient(Color.FromRgb(0x14,0x22,0x2A),Color.FromRgb(0x0E,0x19,0x1F));
    static readonly Brush FaceArmed = Gradient(Color.FromRgb(0x14,0x38,0x3E),Color.FromRgb(0x0E,0x28,0x2D));
    static readonly Brush FaceHot = Gradient(Color.FromRgb(0x22,0x3A,0x44),Color.FromRgb(0x16,0x28,0x30));

    static Brush Frozen(Color c) {
        var brush=new SolidColorBrush(c);
        brush.Freeze();
        return brush;
    }
    static Brush Gradient(Color top,Color bottom) {
        var brush=new LinearGradientBrush(top,bottom,90);
        brush.StartPoint=new Point(0,0);
        brush.EndPoint=new Point(0,1);
        brush.Freeze();
        return brush;
    }

    internal ControlsPage(Window view, Func<string> sessionOf, Func<IDisposable> leaseOf, Action<string> activity) {
        this.view=view;this.sessionOf=sessionOf;this.leaseOf=leaseOf;this.activity=activity;
        status=new TextBlock {Style=Hint(),Text="",Margin=new Thickness(0,8,0,0),TextWrapping=TextWrapping.Wrap};
        presetNote=new TextBlock {Style=Hint(),Text="",Margin=new Thickness(2,2,0,0),FontSize=12};
    }

    Style Hint() { return (Style)view.Resources["Hint"]; }
    Style CardStyle() { return (Style)view.Resources["Card"]; }
    Style SectionStyle() { return (Style)view.Resources["Section"]; }
    Brush Res(string key) { return (Brush)view.Resources[key]; }

    // ---------------------------------------------------------------- building

    internal void Build(StackPanel page) {
        // The page heading and its subtitle live in Shell.xaml with the other pages,
        // so this method only adds the cards.
        page.Children.Add(LayoutCard());
        foreach(var group in KeyBindings.Groups) page.Children.Add(GroupCard(group));
        Reload();
    }

    UIElement LayoutCard() {
        var body=new StackPanel();
        body.Children.Add(new TextBlock {Text="Layout",Style=SectionStyle()});
        body.Children.Add(new TextBlock {
            Style=Hint(),
            Text="Classic PC is Night Drive's recommended layout. Editing any binding switches the layout to Custom."});

        var row=new WrapPanel {Margin=new Thickness(0,2,0,4)};
        var classic=new Button {Content="Use Classic PC layout",Margin=new Thickness(0,4,6,4),Padding=new Thickness(10,4,10,4)};
        classic.Click+=(s,e)=>Guard(LoadClassic);
        var clear=new Button {Content="Clear all bindings",Margin=new Thickness(0,4,6,4),Padding=new Thickness(10,4,10,4)};
        clear.Click+=(s,e)=>Guard(ClearAll);
        var save=new Button {Content="Save as profile\u2026",Margin=new Thickness(0,4,6,4),Padding=new Thickness(10,4,10,4)};
        save.Click+=(s,e)=>Guard(()=>Transfer(false));
        var load=new Button {Content="Load profile\u2026",Margin=new Thickness(0,4,6,4),Padding=new Thickness(10,4,10,4)};
        load.Click+=(s,e)=>Guard(()=>Transfer(true));
        row.Children.Add(classic);row.Children.Add(clear);row.Children.Add(save);row.Children.Add(load);
        body.Children.Add(row);
        body.Children.Add(presetNote);
        body.Children.Add(status);

        return new Border {Style=CardStyle(),Child=body};
    }

    UIElement GroupCard(string group) {
        var body=new StackPanel();
        body.Children.Add(new TextBlock {Text=group,Style=SectionStyle()});
        foreach(var item in KeyBindings.Actions.Where(a=>a.Group==group)) body.Children.Add(ActionRow(item));
        return new Border {Style=CardStyle(),Child=body};
    }

    UIElement ActionRow(KeyBindings.Action item) {
        var grid=new Grid {Margin=new Thickness(0,1,0,1)};
        grid.ColumnDefinitions.Add(new ColumnDefinition {Width=new GridLength(1,GridUnitType.Star)});
        grid.ColumnDefinitions.Add(new ColumnDefinition {Width=GridLength.Auto});

        var label=new StackPanel {VerticalAlignment=VerticalAlignment.Center,Margin=new Thickness(0,4,12,4)};
        label.Children.Add(new TextBlock {Text=item.Label,Foreground=Ink,FontSize=13});
        var sub=item.Pad=="\u2014"?item.About:item.About+"  \u00B7  "+item.Pad;
        label.Children.Add(new TextBlock {Text=sub,Style=Hint(),FontSize=11,Margin=new Thickness(0,1,0,0)});
        Grid.SetColumn(label,0);grid.Children.Add(label);

        var caps=new WrapPanel {VerticalAlignment=VerticalAlignment.Center,HorizontalAlignment=HorizontalAlignment.Right};
        Grid.SetColumn(caps,1);grid.Children.Add(caps);
        capRows[item.Key]=caps;

        return grid;
    }

    // A single icon button, so add, remove and reset all look and measure alike.
    Button IconButton(string glyph,string tip,Action work) {
        var button=new Button {
            Content=glyph,Width=25,Height=25,MinWidth=25,Padding=new Thickness(0),
            Margin=new Thickness(0,2,4,2),FontSize=12,FontFamily=new FontFamily("Segoe UI Symbol"),
            ToolTip=tip,Background=Res("FieldFill"),BorderBrush=Res("FieldLine"),BorderThickness=new Thickness(1),
            Foreground=Res("Muted"),HorizontalContentAlignment=HorizontalAlignment.Center,
            VerticalContentAlignment=VerticalAlignment.Center,Cursor=Cursors.Hand};
        button.Click+=(s,e)=>Guard(work);
        AutomationProperties.SetName(button,tip);
        return button;
    }

    Cap KeyCap(string key,int index,string legend,bool unbound) {
        var cap=new Cap {Tag=key+":"+index};
        cap.Text=new TextBlock {
            Text=legend,FontFamily=new FontFamily("Consolas"),FontSize=11.5,FontWeight=FontWeights.SemiBold,
            Foreground=unbound?Res("Muted"):Ink,HorizontalAlignment=HorizontalAlignment.Center,
            VerticalAlignment=VerticalAlignment.Center};
        cap.Face=new Border {
            CornerRadius=new CornerRadius(4),BorderThickness=new Thickness(1),BorderBrush=Res("FieldLine"),
            Background=unbound?FaceUnbound:FaceRest,Padding=new Thickness(9,3,9,3),MinWidth=46,
            Child=cap.Text,SnapsToDevicePixels=true};
        cap.Root=new Border {
            CornerRadius=new CornerRadius(5),Background=CapBase,Padding=new Thickness(0,0,0,2),
            Margin=new Thickness(0,2,4,2),Child=cap.Face,Cursor=Cursors.Hand,Focusable=true,
            ToolTip=unbound?"Not bound. Click, then press a key.":"Click, then press a key. Delete clears it."};
        cap.Root.MouseLeftButtonDown+=(s,e)=>{e.Handled=true;Guard(()=>BeginCapture(key,index));};
        cap.Root.MouseEnter+=(s,e)=>{if(ReferenceEquals(activeCap,cap)||cap.Root.IsKeyboardFocusWithin)return;cap.Face.BorderBrush=CapHover;cap.Face.Background=FaceHot;};
        cap.Root.MouseLeave+=(s,e)=>{if(ReferenceEquals(activeCap,cap))return;cap.Face.BorderBrush=Res("FieldLine");cap.Face.Background=unbound?FaceUnbound:FaceRest;};
        cap.Root.KeyDown+=(s,e)=>{if(e.Key==Key.Enter||e.Key==Key.Space){e.Handled=true;Guard(()=>BeginCapture(key,index));}};
        AutomationProperties.SetName(cap.Root,legend);
        return cap;
    }

    // ---------------------------------------------------------------- rendering

    void RenderAll() {
        foreach(var item in KeyBindings.Actions) RenderAction(item.Key);
        RenderPresetNote();
        RefreshConflicts();
    }

    void RenderAction(string key) {
        WrapPanel row;
        if(!capRows.TryGetValue(key,out row))return;
        row.Children.Clear();
        // Drop stale entries for this action: a row can shrink from three key caps to
        // one, and a lingering tag would let FindCap hand back a detached control.
        foreach(var stale in capByTag.Where(p=>p.Key.StartsWith(key+":",StringComparison.OrdinalIgnoreCase)).Select(p=>p.Key).ToList())
            capByTag.Remove(stale);
        var caps=new List<Cap>();

        var list=SlotsFor(key);
        for(int i=0;i<list.Count;i++) {
            int index=i;
            var vk=list[i];
            var cap=KeyCap(key,index,vk.HasValue?KeyBindings.DisplayName(vk.Value):"Unbound",!vk.HasValue);
            row.Children.Add(cap.Root);
            caps.Add(cap);
            capByTag[cap.Tag]=cap;
            // Extra bindings get a way to drop them, right beside the key they remove.
            if(index>0) row.Children.Add(IconButton("\u00D7","Remove this alternative binding",
                ()=>{var current=SlotsFor(key);if(index<current.Count)current.RemoveAt(index);Touch(key);RenderAction(key);RefreshConflicts();}));
        }
        capSets[key]=caps;

        if(list.Count<3) row.Children.Add(IconButton("+","Add an alternative key for this action",()=>{
            var extra=SlotsFor(key);
            if(extra.Count>0&&!extra[extra.Count-1].HasValue)return; // an empty slot is already waiting
            extra.Add(null);Touch(key);RenderAction(key);RefreshConflicts();
        }));
        row.Children.Add(IconButton("\u21BA","Reset this action to the Classic PC default",()=>ResetAction(key)));
    }

    void RenderPresetNote() {
        if(profile=="classic") {
            presetNote.Text="Layout: Classic PC.";
            presetNote.Foreground=Res("Muted");
        } else if(profile=="modern") {
            presetNote.Text="Layout: Modern PC \u2014 larp's previous built-in layout. Its bindings are the title's own defaults, so they are not listed here. Editing any binding switches this layout to Custom.";
            presetNote.Foreground=Res("Muted");
        } else {
            presetNote.Text="Layout: Custom.";
            presetNote.Foreground=Sea;
        }
    }

    // Night Drive's own Classic preset deliberately binds several keys twice: W is
    // "move forward" on foot and "nose down" in an aircraft, and the two never act at
    // the same time. Warning about those would be noise, so a shared key is only
    // flagged when the sharing differs from what the preset itself does.
    static Dictionary<int,List<string>> PresetOwners() {
        var owners=new Dictionary<int,List<string>>();
        foreach(var pair in KeyBindings.Classic) {
            foreach(var part in pair.Value.Split(new[]{',',';'},StringSplitOptions.RemoveEmptyEntries)) {
                var vk=KeyBindings.Parse(part.Trim());
                if(!vk.HasValue)continue;
                List<string> list;
                if(!owners.TryGetValue(vk.Value,out list)){list=new List<string>();owners[vk.Value]=list;}
                if(!list.Contains(pair.Key))list.Add(pair.Key);
            }
        }
        return owners;
    }

    void RefreshConflicts() {
        var owners=new Dictionary<int,List<string>>();
        foreach(var item in KeyBindings.Actions) {
            foreach(var vk in SlotsFor(item.Key)) {
                if(!vk.HasValue)continue;
                List<string> list;
                if(!owners.TryGetValue(vk.Value,out list)){list=new List<string>();owners[vk.Value]=list;}
                if(!list.Contains(item.Key))list.Add(item.Key);
            }
        }
        var preset=PresetOwners();

        // A key is a genuine clash when more than one action claims it and those
        // claimants are not exactly the ones the Classic preset already shares it with.
        var clashes=new HashSet<int>();
        foreach(var pair in owners) {
            if(pair.Value.Count<2)continue;
            List<string> expected;
            if(preset.TryGetValue(pair.Key,out expected)&&
               expected.Count==pair.Value.Count&&
               expected.All(k=>pair.Value.Contains(k,StringComparer.OrdinalIgnoreCase)))continue;
            clashes.Add(pair.Key);
        }

        foreach(var item in KeyBindings.Actions) {
            List<Cap> caps;
            if(!capSets.TryGetValue(item.Key,out caps)||caps.Count==0)continue;
            var list=SlotsFor(item.Key);
            bool clash=false;
            for(int i=0;i<caps.Count&&i<list.Count;i++) {
                if(list[i].HasValue&&clashes.Contains(list[i].Value)) {
                    clash=true;
                    if(!ReferenceEquals(activeCap,caps[i])) {
                        caps[i].Face.BorderBrush=Warn;
                        caps[i].Face.BorderThickness=new Thickness(2);
                        caps[i].Text.Foreground=Warn;
                    }
                }
            }
            if(!clash&&!ReferenceEquals(activeCap,caps[0])) {
                caps[0].Text.Foreground=list[0].HasValue?Ink:Res("Muted");
            }
        }

        var notes=new List<string>();
        foreach(var vk in clashes) {
            var names=owners[vk].Select(k=>LabelOf(k)).ToList();
            notes.Add(KeyBindings.DisplayName(vk)+" is also used by "+string.Join(", ",names));
        }
        if(notes.Count==0) {
            status.Text="";
            status.Foreground=Res("Muted");
        } else {
            notes.Sort(StringComparer.Ordinal);
            status.Text="Shared keys: "+string.Join("; ",notes)+".";
            status.Foreground=Warn;
        }
    }

    static string LabelOf(string key) {
        var item=KeyBindings.Actions.FirstOrDefault(a=>a.Key.Equals(key,StringComparison.OrdinalIgnoreCase));
        return item==null?key:item.Label;
    }

    // ---------------------------------------------------------------- model

    List<int?> SlotsFor(string key) {
        List<int?> list;
        if(!slots.TryGetValue(key,out list)){list=new List<int?>{null};slots[key]=list;}
        return list;
    }

    void Touch(string key) {
        touched.Add(key);
        if(profile!="custom"){profile="custom";RenderPresetNote();}
    }

    // One list of virtual keys per action, with null meaning "not bound".
    void SetFromStored(Dictionary<string,string> stored) {
        slots.Clear();
        var effective=KeyBindings.Effective(stored);
        foreach(var item in KeyBindings.Actions) {
            var list=new List<int?>();
            string raw;
            if(effective.TryGetValue(item.Key,out raw)) {
                foreach(var part in raw.Split(new[]{',',';'},StringSplitOptions.RemoveEmptyEntries)) {
                    var text=part.Trim();
                    if(text.Length==0||text.Equals("none",StringComparison.OrdinalIgnoreCase))continue;
                    var vk=KeyBindings.Parse(text);
                    if(vk.HasValue)list.Add(vk);
                }
            }
            if(list.Count==0)list.Add(null);
            slots[item.Key]=list;
        }
        profile=KeyBindings.ProfileOf(stored);
    }

    Dictionary<string,string> ToStored() {
        var map=new Dictionary<string,string>(StringComparer.OrdinalIgnoreCase);
        map["profile"]=profile=="custom"||profile=="modern"?"custom":"classic";
        foreach(var pair in slots) {
            var names=pair.Value.Where(v=>v.HasValue).Select(v=>KeyBindings.ToIni(v.Value)).ToList();
            map[pair.Key]=names.Count==0?Unbound:string.Join(", ",names);
        }
        return map;
    }

    // ---------------------------------------------------------------- loading

    internal void Reload() {
        EndCapture();
        touched.Clear();
        try {
            var file=Path.Combine(sessionOf(),"controls.ini");
            var stored=KeyBindings.Read(file);
            SetFromStored(stored);
            RenderAll();
            if(!File.Exists(file)) {
                status.Text="No custom bindings yet. Choosing a key writes a new controls.ini for this title folder.";
                status.Foreground=Res("Muted");
            }
        } catch(Exception e) {
            // No game folder chosen yet: still show the layout so it can be browsed.
            SetFromStored(new Dictionary<string,string>(StringComparer.OrdinalIgnoreCase));
            profile="classic";
            RenderAll();
            status.Text=e.Message;
            status.Foreground=Warn;
        }
    }

    void LoadClassic() {
        slots.Clear();
        foreach(var item in KeyBindings.Actions) {
            var list=new List<int?>();
            string raw;
            if(KeyBindings.Classic.TryGetValue(item.Key,out raw))
                foreach(var part in raw.Split(new[]{',',';'},StringSplitOptions.RemoveEmptyEntries)) {
                    var vk=KeyBindings.Parse(part.Trim());
                    if(vk.HasValue)list.Add(vk);
                }
            if(list.Count==0)list.Add(null);
            slots[item.Key]=list;
        }
        profile="classic";
        touched.Clear();
        RenderAll();
        Save();
        status.Text="Classic PC layout applied and saved.";
        status.Foreground=Sea;
    }

    void ClearAll() {
        foreach(var key in slots.Keys.ToList()) { var list=new List<int?>();list.Add(null);slots[key]=list; }
        profile="custom";
        touched.Clear();
        RenderAll();
        Save();
        status.Text="Every binding cleared. Actions with no key will do nothing.";
        status.Foreground=Warn;
    }

    void ResetAction(string key) {
        string raw;
        var list=new List<int?>();
        if(KeyBindings.Classic.TryGetValue(key,out raw))
            foreach(var part in raw.Split(new[]{',',';'},StringSplitOptions.RemoveEmptyEntries)) {
                var vk=KeyBindings.Parse(part.Trim());
                if(vk.HasValue)list.Add(vk);
            }
        if(list.Count==0)list.Add(null);
        slots[key]=list;
        touched.Remove(key);
        RenderAction(key);
        RefreshConflicts();
        Save();
    }

    // ---------------------------------------------------------------- capture

    Cap FindCap(string key,int index) {
        Cap cap;
        return capByTag.TryGetValue(key+":"+index,out cap)?cap:null;
    }

    void BeginCapture(string key,int index) {
        EndCapture();
        var cap=FindCap(key,index);
        if(cap==null)return;
        action=key;slot=index;activeCap=cap;

        // Look pressed while listening, and say what is expected.
        cap.Face.BorderBrush=Sea;
        cap.Face.BorderThickness=new Thickness(2);
        cap.Face.Background=FaceArmed;
        cap.Text.Foreground=Sea;
        cap.Text.FontFamily=new FontFamily("Segoe UI");
        cap.Text.FontSize=11;
        cap.Text.Text="Press a key\u2026";
        cap.Face.RenderTransform=new TranslateTransform(0,1);

        cap.Root.PreviewKeyDown+=OnCaptureKey;
        cap.Root.PreviewMouseDown+=OnCaptureMouse;
        cap.Root.Focus();
        Keyboard.Focus(cap.Root);
        activity("Waiting for a key to bind to "+LabelOf(key)+".");
    }

    void OnCaptureKey(object sender,KeyEventArgs e) {
        if(activeCap==null)return;
        e.Handled=true;
        var key=e.Key==Key.System?e.SystemKey:e.Key;
        if(key==Key.Escape){EndCapture();status.Text="Binding cancelled.";status.Foreground=Res("Muted");return;}
        if(key==Key.Delete||key==Key.Back) { Assign(null); return; }
        int vk=KeyInterop.VirtualKeyFromKey(key);
        if(vk==0)return;
        Assign(vk);
    }

    void OnCaptureMouse(object sender,MouseButtonEventArgs e) {
        if(activeCap==null)return;
        e.Handled=true;
        int vk;
        switch(e.ChangedButton) {
            case MouseButton.Left: vk=0x01;break;
            case MouseButton.Right: vk=0x02;break;
            case MouseButton.Middle: vk=0x04;break;
            case MouseButton.XButton1: vk=0x05;break;
            case MouseButton.XButton2: vk=0x06;break;
            default: return;
        }
        Assign(vk);
    }

    void Assign(int? vk) {
        var key=action;
        int index=slot;
        EndCapture();
        if(key==null)return;
        var list=SlotsFor(key);
        // Pressing a key that is already the action's own binding just keeps it.
        if(vk.HasValue&&list.Any(v=>v==vk.Value)) {
            Touch(key);RenderAction(key);RefreshConflicts();Save();return;
        }
        while(list.Count<=index)list.Add(null);
        list[index]=vk;
        // Collapse a trailing empty slot so the row does not grow without reason.
        while(list.Count>1&&!list[list.Count-1].HasValue)list.RemoveAt(list.Count-1);
        if(list.Count==0)list.Add(null);
        Touch(key);
        RenderAction(key);
        RefreshConflicts();
        Save();
        status.Text=vk.HasValue
            ? KeyBindings.DisplayName(vk.Value)+" set for "+LabelOf(key)+"."
            : LabelOf(key)+" is no longer bound.";
        status.Foreground=vk.HasValue?Sea:Res("Muted");
        if(vk.HasValue)activity(LabelOf(key)+" bound to "+KeyBindings.DisplayName(vk.Value)+".");
    }

    void EndCapture() {
        if(activeCap!=null) {
            activeCap.Root.PreviewKeyDown-=OnCaptureKey;
            activeCap.Root.PreviewMouseDown-=OnCaptureMouse;
            activeCap=null;
        }
        if(action!=null) {
            action=null;slot=-1;
            // Repaint from the model so the "Press a key" prompt never sticks.
            foreach(var item in KeyBindings.Actions) RenderAction(item.Key);
            RefreshConflicts();
        }
    }

    internal void CancelCapture() { EndCapture(); }

    // ---------------------------------------------------------------- saving

    void Save() {
        var file=Path.Combine(sessionOf(),"controls.ini");
        string original=File.Exists(file)?File.ReadAllText(file):null;
        var text=KeyBindings.Merge(original,ToStored());
        using(leaseOf()) {
            var stage=file+"."+Guid.NewGuid().ToString("N")+".tmp";
            try {
                File.WriteAllText(stage,text);
                if(File.Exists(file)) File.Replace(stage,file,null); else File.Move(stage,file);
            } finally { if(File.Exists(stage))File.Delete(stage); }
        }
        activity("Saved control bindings to "+file+".");
    }

    void Transfer(bool load) {
        const string filter="larp control bindings (*.ini)|*.ini";
        var file=Path.Combine(sessionOf(),"controls.ini");
        if(load) {
            var dialog=new Microsoft.Win32.OpenFileDialog {Filter=filter};
            if(dialog.ShowDialog(view)!=true)return;
            using(leaseOf()) {
                if(File.Exists(file))File.Copy(file,Path.Combine(Path.GetDirectoryName(file),"controls-backup-"+Guid.NewGuid().ToString("N")+".ini"));
                File.Copy(dialog.FileName,file,true);
            }
            Reload();
            status.Text="Profile loaded. The previous bindings were backed up.";
            status.Foreground=Sea;
        } else {
            var dialog=new Microsoft.Win32.SaveFileDialog {Filter=filter,FileName="controls.ini",DefaultExt=".ini"};
            if(dialog.ShowDialog(view)!=true)return;
            Save();
            File.Copy(file,dialog.FileName,true);
            status.Text="Profile saved to "+Path.GetFileName(dialog.FileName)+".";
            status.Foreground=Sea;
        }
    }

    void Guard(Action work) {
        try{work();}
        catch(Exception e){status.Text=e.Message;status.Foreground=Warn;}
    }
}
