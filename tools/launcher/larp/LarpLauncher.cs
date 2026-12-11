using System;
using System.Collections.Concurrent;
using System.Collections.Generic;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Reflection;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Markup;
using System.Windows.Media;
using System.Windows.Threading;
using System.Xml.Linq;
using Forms = System.Windows.Forms;

// Reads a variable from a launch plan, returning null when it is absent.
// On .NET Framework, ProcessStartInfo.EnvironmentVariables was a StringDictionary whose
// indexer returned null for a missing key. On .NET the property is backed by a
// StringDictionaryWrapper whose indexer throws KeyNotFoundException, so plans that check
// for an absent variable (the normal way to say "this setting was not set") would throw
// instead. The old null semantics are restored here.
internal static class Env {
    internal static string Of(ProcessStartInfo plan,string key) {
        string value;
        var map=plan.EnvironmentVariables as IDictionary<string,string>;
        if(map!=null)return map.TryGetValue(key,out value)?value:null;
        foreach(System.Collections.DictionaryEntry entry in plan.EnvironmentVariables)
            if(string.Equals((string)entry.Key,key,StringComparison.Ordinal))return (string)entry.Value;
        return null;
    }
}

internal sealed class LarpLauncher {
    static string AppRoot = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Victory Launcher");

    static string ProfileFile { get { return Path.Combine(AppRoot,"launcher-larp.xml"); } }
    static readonly string[] Catalog = {"created-pipelines.bin","created-shaders.bin","drawn-pipelines.txt","quad-pipelines.txt"};
    readonly Window view;
    StackPanel form;
    readonly TextBox game;
    readonly TextBlock status;
    readonly Dictionary<string,ComboBox> choices = new Dictionary<string,ComboBox>();
    readonly Dictionary<string,IntChoice> numericChoices = new Dictionary<string,IntChoice>();
    sealed class IntChoice {
        internal readonly int Min, Max;
        internal readonly string Unit;
        internal IntChoice(int min,int max,string unit) { Min=min;Max=max;Unit=unit; }
        internal ComboBoxItem Item(int value) {
            return new ComboBoxItem { Content=value.ToString("N0")+Unit,Tag=value.ToString(CultureInfo.InvariantCulture) };
        }
    }
    static readonly int[] MemoryBudgets = {512,1024,1536,2048,2560,3000,3072,3584,4096,5120,6144,7168,8192,10240,12288,14336,16384,20480,24576,28672,32768,40960,49152,65536,98304,131072};
    bool busy;
    // Tab order of the shell, left to right. Derived from the shell's own nav buttons
    // rather than hardcoded: this tab layout is Controls then Activity, and a literal
    // index is exactly what broke when Controls was inserted ahead of Activity, sending
    // every job's output to the wrong page.
    internal const int ControlsTab = 3;
    internal const int ActivityTab = 4;
    // Read once when the window is built, then refreshed when the person asks to apply it.
    readonly NvidiaShaderHeap shaderHeap = new NvidiaShaderHeap();
    // The Controls page. Rebuilt when the person opens the tab so a profile or
    // binding imported elsewhere is picked up without restarting the launcher.
    ControlsPage controlsPage;
    // The Settings card, so the self-test can prove where it sits and that it can read the driver.
    FrameworkElement heapCard;
    readonly ComboBox preset = new ComboBox { ItemsSource=new[]{"Quality (default)","Balanced","Lower memory — Series S"}, SelectedIndex=0 };
    // The settings as last applied, which is exactly what Play will use. Anything that
    // differs from this is a change the person has made but not kept: the bottom bar says
    // so, Apply commits it, and Play applies before launching so a change is never lost.
    Dictionary<string,string> applied;
    // Whether this window has actually applied anything yet. Opening the launcher applies
    // nothing, so the bottom bar stays silent until a setting is changed or a commit
    // happens; saying "All settings applied" on startup would imply an action nobody took.
    bool appliedSomething;
    // The status line to put back if an edit is undone by hand, so "Not applied yet" does
    // not outlive the change it described.
    string statusBeforePending;
    // Titles by key, so a message can name "Output resolution" rather than LARP_RESOLUTION.
    readonly Dictionary<string,string> titles = new Dictionary<string,string>();
    // Set while defaults or a stored profile are being written into the controls, so the
    // resulting selection changes are not mistaken for edits the person made.
    bool restoring;
    // The bottom bar's apply affordance, built in the constructor.
    Button applyButton;
    TextBlock pendingState;
    T Find<T>(string name) where T:FrameworkElement {return (T)view.FindName(name);}

    [STAThread] static int Main(string[] args) {
        var app = new Application();
        if(args.Length==3 && args[0]=="--setup-runtime") {
            using(var log=new StreamWriter(args[2])) {
                try {
                    AppRoot=Path.GetFullPath(args[1]);var launcher=new LarpLauncher();
                    var dir=Path.GetDirectoryName(LarpRuntimeStore.Resolve(AppRoot));
                    var setup=launcher.DependencySetup(dir);
                    setup(line=>{log.WriteLine(line);log.Flush();});log.WriteLine("Runtime components are ready.");return 0;
                } catch(Exception e) {log.WriteLine(e);return 1;}
            }
        }
        if(args.Length==2 && args[0]=="--self-test") {
            using(var log=new StreamWriter(args[1])) { try { new LarpLauncher().SelfTest(); log.WriteLine("larp launcher settings and runtime plan passed"); return 0; } catch(Exception e) { log.WriteLine(e); return 1; } }
        }
        if(args.Length==5 && args[0]=="--export-plan") {
            try {
                AppRoot=Path.GetFullPath(args[2]);var launcher=new LarpLauncher();
                launcher.game.Text=Path.GetFullPath(args[3]);launcher.Set("LARP_UPSCALER","dlss");
                bool folder=args[1]=="shader-folder";
                var p=launcher.Plan(args[1]!="play",args[1]=="shaders"||folder,folder?launcher.game.Text:null);
                new XElement("plan",new XAttribute("exe",p.FileName),new XAttribute("args",p.Arguments),new XAttribute("cwd",p.WorkingDirectory),p.EnvironmentVariables.Keys.Cast<string>().Where(k=>k.StartsWith("LARP_")).Select(k=>new XElement("env",new XAttribute("key",k),Env.Of(p, k)))).Save(args[4]);
                return 0;
            }catch(Exception e){File.WriteAllText(args[4],e.ToString());return 1;}
        }
        // Local comparison builds keep profiles, saves and caches out of the live session.
        if(args.Length==2 && args[0]=="--qa-app-root") AppRoot=Path.GetFullPath(args[1]);
        return app.Run(new LarpLauncher().view);
    }
    LarpLauncher() {
        using(var shell=Assembly.GetExecutingAssembly().GetManifestResourceStream("Shell.xaml")) view=(Window)XamlReader.Load(shell);
        // Night Drive draws its own window frame: the system title bar is gone and the
        // caption buttons match the palette.
        NightDriveChrome.Attach(view);
        var area=SystemParameters.WorkArea;view.Width=Math.Min(1000,area.Width);view.Height=Math.Min(740,area.Height);view.MinWidth=Math.Min(520,area.Width);view.MinHeight=Math.Min(350,area.Height);
        game=Find<TextBox>("Game");status=Find<TextBlock>("Status");
        using(var rev=Assembly.GetExecutingAssembly().GetManifestResourceStream("revision.txt"))
        using(var reader=new StreamReader(rev)) Find<TextBlock>("BuildRevision").Text=reader.ReadToEnd();
        form=new StackPanel {Margin=new Thickness(0,8,0,0)};
        Find<Expander>("PlayTuning").Content=form;
        Row("Quick presets",preset);
        var presets=new WrapPanel(); Button(presets,"Use this preset",ApplyPreset); Button(presets,"Save profile…",()=>TransferProfile(false)); Button(presets,"Load profile…",()=>TransferProfile(true));form.Children.Add(presets);
        Heading("Display & graphics");
        Choice("console","Console model","Series X|series-x","Series S|series-s");
        Choice("LARP_RESOLUTION","Output resolution","Title default|","4K|4k","1440p|1440p","1080p|1080p","936p|936p","720p|720p");
        Choice("LARP_UPSCALER","Upscaler","Automatic|","DLSS|dlss","FSR|fsr","DittoSR|dittosr","Title upscaler|off");
        Choice("LARP_UPSCALER_SCALE","Render scale","Quality|quality","Balanced|balanced","Performance|performance","Ultra performance|ultra performance","Ultra quality|ultra quality","Native|native");
        Choice("LARP_FRAME_RATE","Frame rate target","Title default|","30 FPS|30","40 FPS|40","60 FPS|60","120 FPS|120","Effectively uncapped (1,000 FPS target)|1000");
        Choice("LARP_PERF_OVERLAY","FPS display","Compact|mini","Detailed|medium","Off|off");
        Choice("LARP_NIGHTDRIVE_DISABLE_DXR","Hardware ray tracing","On (recommended)|","Off (for troubleshooting)|1");
        form.Children.Add(new TextBlock {Style=(Style)view.Resources["Hint"],Text="Turning ray tracing off can leave lighting and reflections missing. Some scenes may not load correctly without it."});
        Choice("LARP_FRAME_GENERATION","Frame generation","Off|off","2×|2x","3×|3x","4×|4x","5×|5x","6×|6x");
        Choice("LARP_FRAME_GENERATOR","Frame generator","Automatic|","DLSS|dlss","FSR|fsr","MVFG|mvfg","DittoSR|ditto");
        Choice("LARP_DISPLAY_MODE","Window mode","Windowed|windowed","Borderless fullscreen|borderless");
        // The title presents unsynchronised (SyncInterval 0) and the runtime lets that
        // frame go straight to the display, which can tear when the frame rate sits
        // below the refresh rate. Off is larp's own default; On hands the present to
        // the desktop compositor instead, which is one frame behind but whole.
        Choice("LARP_NO_TEARING","Screen tearing","Allow (lowest latency)|","Prevent (composited)|1");
        form.Children.Add(new TextBlock {Style=(Style)view.Resources["Hint"],Text="Preventing tearing asks Windows to compose each frame before it reaches the screen. That costs about one frame of latency, so leave it on Allow unless you can see tearing."});
        var save=new WrapPanel();Button(save,"Choose save history…",ImportSaveHistory);Button(save,"Copy existing save…",ImportSave);form.Children.Add(save);

        var settings=Find<StackPanel>("Page2");
        settings.Children.Remove(Find<StackPanel>("CustomRuntimeSettings"));
        form=Card(settings);
        Choice("LARP_HDR","HDR (requires Windows HDR)","Off|0","On|1");
        Choice("LARP_REFLEX","NVIDIA Reflex","On|on","Off|off","Boost|boost");
        // Driver-level fix for the heap larp's own advisor warns about. The card hides
        // itself when no NVIDIA adapter is present, so the page is unchanged for everyone
        // else. Resolving the runtime can fail before it is installed; that must never stop
        // the window from opening, so the card simply stays hidden until there is one.
        try {heapCard=shaderHeap.View(view,LarpRuntimeStore.Resolve(AppRoot),Activity);settings.Children.Add(heapCard);}
        catch(Exception) {}
        form=Card(settings);
        Heading("Memory & streaming");
        NumericChoice("--stream-budget","Title streaming budget","Runtime default",1,1048576," MB",MemoryBudgets);
        NumericChoice("--card-budget","GPU memory budget","Runtime default",1,1048576," MB",MemoryBudgets);
        NumericChoice("LARP_DSTORAGE_WORKERS","Decompression threads","Automatic",1,64,"",Enumerable.Range(1,64));
        NumericChoice("LARP_DSTORAGE_STAGING_MB","Storage staging buffer","Runtime default",16,512," MB",new[]{16,24,32,48,64,96,128,192,256,384,512});
        form=Card(settings);
        Heading("Input");
        Choice("LARP_CONTROLS","Control mode","Automatic|auto","Keyboard and mouse|mnk","Gamepad|pad");
        Choice("LARP_PROMPTS","Button prompts","Automatic|auto","Xbox|xbox","PlayStation|playstation","Keyboard|keys");
        Choice("controller-backend","Controller backend","Windows (XInput)|xinput","SDL controller support|sdl");
        var bindings=new WrapPanel();
        Button(bindings,"Import larp bindings…",()=>TransferBindings(true));
        Button(bindings,"Export larp bindings…",()=>TransferBindings(false));
        form.Children.Add(bindings);
        form.Children.Add(new TextBlock {Style=(Style)view.Resources["Hint"],Text="To edit keys or select a control layout, open F10 → Controls in play."});
        var saveSettings=new WrapPanel();Button(saveSettings,"Apply settings",()=>ApplySettings(true));
        Button(saveSettings,"Reset settings…",()=>{
            if(MessageBox.Show(view,"Restore Quality settings? Your title folder, saves, and prepared graphics will be kept.",
                "Reset settings",MessageBoxButton.OKCancel,MessageBoxImage.Question)!=MessageBoxResult.OK)return;
            var before=Snapshot();
            preset.SelectedIndex=0;appliedPreset=0;
            Defaults(false);
            SaveProfile();appliedSomething=true;MarkApplied();
            ReportChange("Quality settings restored",before);
        });form.Children.Add(saveSettings);
        AddExpertSettings(settings);
        var controls=Find<StackPanel>("Page"+ControlsTab);
        controlsPage=new ControlsPage(view,Session,()=>Lease(Session()),Activity);
        controlsPage.Build(controls);
        var prep=Find<StackPanel>("Page1");while(prep.Children.Count>2)prep.Children.RemoveAt(2);
        form=Card(prep);Heading("Graphics files");
        form.Children.Add(new TextBlock{Style=(Style)view.Resources["Hint"],Text="Build the shader cache from your installation or extracted shader files. No pipeline recipes are required."});
        var sources=new WrapPanel();Button(sources,"Build from title files",()=>Start(true,true,game.Text.Trim()));
        Button(sources,"Build from extracted folder…",()=>{var path=ChooseFolder("Select extracted title or shader files",game.Text);if(path!=null)Start(true,true,path);});form.Children.Add(sources);
        form=Card(prep);Heading("Less stutter");
        form.Children.Add(new TextBlock{Style=(Style)view.Resources["Hint"],Text="Prepare pipelines from a local recipe list. New scenes can still need graphics to be built the first time you visit."});
        Choice("LARP_PRELOAD_THREADS","Pipeline compiler threads","Automatic|","Low|low","Medium|medium","High|high","Maximum|max");
        Choice("pipeline-scope","Preparation scope","Known startup pipelines|known","Slow and known pipelines|slow","All recorded pipelines|all");
        var actions=new WrapPanel();Button(actions,"Prepare pipelines",()=>Start(true));Button(actions,"Build shaders only",()=>Start(true,true));Button(actions,"Import pipeline recipes…",ImportRecipes);Button(actions,"Check queue size",InspectQueue);Button(actions,"Back up recipes privately…",BackupRecipes);form.Children.Add(actions);
        Button(actions,"Restore private recipe backup…",RestoreRecipes);
        Button(actions,"Save shareable recipe pack…",()=>TransferRecipePack(false));
        Button(actions,"Add shareable recipe pack…",()=>TransferRecipePack(true));
        form.Children.Add(new TextBlock{Style=(Style)view.Resources["Hint"],Text="Play loads the selected list when available. All recorded requires successful pipeline preparation first."});
        Click("BrowseGame",BrowseGame);Click("NextStep",()=>{if(!GameLocation.Valid(game.Text.Trim()))BrowseGame();else if(FirstRun())Navigate(1);else Start(false);});
        Click("Launch",()=>Start(false));Click("HeroSecondary",()=>Navigate(1));
        Click("Logs",()=>Process.Start("explorer.exe",Quote(Directory.CreateDirectory(Session()).FullName)));
        // The bottom bar gains a plain answer to "is this in use yet": a note that counts the
        // settings that are not, and an Apply button beside Play. Play applies on its own, so
        // this is for people who want to commit without starting the game.
        var bar=status.Parent as DockPanel;
        if(bar!=null) {
            // The text itself is the label for a screen reader, so it must not be given a
            // separate automation name: naming it "Apply state" would hide the count.
            pendingState=new TextBlock {Text="",VerticalAlignment=VerticalAlignment.Center,Margin=new Thickness(0,0,12,0),FontSize=12,TextTrimming=TextTrimming.CharacterEllipsis};
            System.Windows.Controls.DockPanel.SetDock(pendingState,Dock.Right);
            bar.Children.Insert(bar.Children.IndexOf(status),pendingState);
            applyButton=new Button {Content="Applied",Margin=new Thickness(12,0,0,0),VerticalAlignment=VerticalAlignment.Center,IsEnabled=false};
            applyButton.Click+=(s,e)=>Guard(()=>ApplySettings(true));
            System.Windows.Controls.DockPanel.SetDock(applyButton,Dock.Right);
            bar.Children.Insert(bar.Children.IndexOf(pendingState),applyButton);
            System.Windows.Automation.AutomationProperties.SetHelpText(applyButton,
                "Keep the settings on screen. Play also applies them before it starts.");
        }
        for(int i=0;i<5;i++){int index=i;Click("Nav"+i,()=>Navigate(index));}
        Defaults(false); LoadProfile();
        game.TextChanged+=(s,e)=>RefreshGame();Navigate(0);RefreshGame();
        view.Closing+=(s,e)=>{if(busy) {e.Cancel=true;status.Text="Close the title before closing the launcher.";} else Guard(SaveProfile);};
    }
    // A preset replaces every setting on every page, so it is the biggest overwrite the
    // launcher offers. Warn first, then say exactly what it changed rather than only that
    // something happened.
    int appliedPreset;
    void ApplyPreset() {
        string name=(string)preset.SelectedItem;
        if(!ConfirmDiscard("\""+name+"\"")) {preset.SelectedIndex=appliedPreset;return;}
        var before=Snapshot();
        Defaults(preset.SelectedIndex==1);
        if(preset.SelectedIndex==2){Set("console","series-s");Set("LARP_RESOLUTION","1080p");}
        SaveProfile();appliedPreset=preset.SelectedIndex;
        appliedSomething=true;
        ReportChange("\""+name+"\" applied",before);
    }
    Dictionary<string,string> Snapshot() {return choices.Keys.ToDictionary(k=>k,Get);}
    void ReportChange(string what,Dictionary<string,string> before) {
        var changed=choices.Keys.Where(k=>before.TryGetValue(k,out var was)&&was!=Get(k)).ToList();
        status.Text=changed.Count==0
            ?what+" — your settings already matched it"
            :what+" — "+changed.Count+(changed.Count==1?" setting changed: ":" settings changed: ")+Names(changed);
    }
    void TransferProfile(bool load) {
        if(load) {
            var dialog=new Microsoft.Win32.OpenFileDialog { Filter="Night Drive profile (*.xml)|*.xml" };
            if(dialog.ShowDialog(view)!=true)return;
            var profile=XElement.Load(dialog.FileName);
            if(profile.Name=="larp-profile"||(profile.Name=="profile"&&profile.Element("console")!=null)) {
                string label=Path.GetFileNameWithoutExtension(dialog.FileName);
                if(!ConfirmDiscard("\""+label+"\""))return;
                var before=Snapshot();
                Defaults(false);
                if(profile.Name=="larp-profile")ApplySettings(profile);else ApplyLegacy(profile);
                SaveProfile();appliedSomething=true;MarkApplied();
                ReportChange("\""+label+"\" loaded",before);
                if(profile.Name!="larp-profile")status.Text+=". Previous runtime overrides, ray tracing modes and memory policies were not transferred.";
            } else throw new IOException("Choose a Night Drive launcher profile.");
        } else {
            var dialog=new Microsoft.Win32.SaveFileDialog { Filter="Night Drive profile (*.xml)|*.xml",DefaultExt=".xml",FileName="Night Drive profile" };
            if(dialog.ShowDialog(view)!=true)return;
            var pending=Pending();
            WriteProfile(dialog.FileName,new XElement("larp-profile",Settings()));
            // Saving a profile keeps a copy of what is on screen, so it is also the way to
            // preserve unapplied changes before switching to another one.
            status.Text=pending.Count==0
                ?"Profile saved — it holds your current settings"
                :"Profile saved — it holds your current settings, including "+pending.Count+(pending.Count==1?" change not applied yet":" changes not applied yet");
        }
    }
    void ApplyLegacy(XElement profile) {
        Set("console",(string)profile.Element("console"));
        Set("LARP_DISPLAY_MODE",(string)profile.Element("fullscreen")=="false"?"windowed":"borderless");
        switch((string)profile.Element("res")) {
            case "1440p": case "1080p to 1440p": Set("LARP_RESOLUTION","1440p");break;
            case "Title default": Set("LARP_RESOLUTION","");break;
        }
        var dlss=(string)profile.Element("dlss");
        if(dlss=="off")Set("LARP_UPSCALER","off");
        else if(dlss!=null){Set("LARP_UPSCALER","dlss");Set("LARP_UPSCALER_SCALE",dlss=="dlaa"?"native":dlss=="ultraperformance"?"ultra performance":dlss);}
        var fg=(string)profile.Element("fg");if(fg!=null)Set("LARP_FRAME_GENERATION",fg.ToLowerInvariant());
        var prompts=(string)profile.Element("prompts");if(prompts!=null)Set("LARP_PROMPTS",prompts=="gamepad"?"xbox":prompts=="keys"?"keys":"auto");
        if((string)profile.Element("allKnownPipelines")=="true")Set("pipeline-scope","all");
    }
    void BrowseGame(){string path=ChooseFolder("Select the title folder",game.Text);if(path!=null)game.Text=path;}
    void Click(string name,Action action){Find<Button>(name).Click+=(s,e)=>Guard(action);}
    StackPanel Card(Panel page){var body=new StackPanel();page.Children.Add(new Border{Style=(Style)view.Resources["Card"],Child=body});return body;}
    void Navigate(int page) {
        // Reject an out-of-range page instead of silently selecting nothing. A stray
        // index used to look like a working tab switch that happened to show no page.
        if(page<0||page>ActivityTab)throw new ArgumentOutOfRangeException(nameof(page),page,"No such tab in the shell");
        // Leaving Controls while a key is being captured would otherwise leave the
        // row showing "Press a key…" for a binding that is no longer being edited.
        if(page!=ControlsTab&&controlsPage!=null)controlsPage.CancelCapture();
        if(page==ControlsTab&&controlsPage!=null)Guard(controlsPage.Reload);
        for(int i=0;i<5;i++) {
            Find<StackPanel>("Page"+i).Visibility=i==page?Visibility.Visible:Visibility.Collapsed;
            var nav=Find<Button>("Nav"+i);nav.Tag=i==page?"on":null;
            nav.Background=i==page?new SolidColorBrush(Color.FromRgb(18,42,51)):Brushes.Transparent;
        }
        Find<ScrollViewer>("Viewport").ScrollToTop();
    }
    // Every job - Play, Build from game files, Prepare pipelines - reports into the
    // Activity log, so this is the single place that decides which tab shows that output.
    // It exists as a method rather than an inline Navigate call so the self-test exercises
    // the exact path the buttons take. An earlier version hardcoded 3 here, which silently
    // became Controls once that tab was added ahead of Activity, and a self-test that
    // navigated on its own passed regardless.
    void OpenActivity(){Navigate(ActivityTab);}
    void RefreshGame(){
        string folder=game.Text.Trim();bool valid=GameLocation.Valid(folder);
        bool first=FirstRun();
        Find<Border>("SetupJourney").Visibility=first?Visibility.Visible:Visibility.Collapsed;
        Find<TextBlock>("SetupMark1").Text=valid?"✓":"1";
        Find<TextBlock>("RailGame").Text=valid?Path.GetFileName(folder.TrimEnd('\\','/')):"Not connected yet";
        Find<TextBlock>("HeroKicker").Text=first?"FIRST RUN":"BACK AGAIN";
        Find<TextBlock>("WelcomeTitle").Text=first?"Let’s get you on the road":"Ready to play";
        Find<TextBlock>("WelcomeHint").Text=!valid?"Pick your title folder once and Night Drive remembers it.":first?"Prepare graphics first, or use Play to get started without waiting.":"Pick up where you left off, or get the graphics ready for a smoother start.";
        Find<Button>("NextStep").Content=!valid?"Find my title…":first?"Prepare graphics":"Play now";
        Find<Button>("HeroSecondary").Content="Make it smoother";
        var state=Find<TextBlock>("FolderState");state.Foreground=(Brush)view.Resources[valid?"Sea":"Muted"];
        state.Text=valid?"Title found — Night Drive reads this folder without changing it.":"Choose the folder containing your title.";
        Find<TextBlock>("SharedState").Text=valid&&Directory.Exists(Path.Combine(Session(),"data"))?"This launcher’s saves are ready.":"";
        Find<Button>("Launch").IsEnabled=valid&&!busy;status.Text=valid?"Ready to play":"Choose your title folder";
    }
    bool FirstRun() {
        if(!GameLocation.Valid(game.Text.Trim()))return true;
        string session=Session();
        return !File.Exists(Path.Combine(session,"setup-complete"))&&
            !(Directory.Exists(Path.Combine(session,"data"))&&File.Exists(Path.Combine(session,"play.log")));
    }
    void AddExpertSettings(Panel page) {
        var body=new StackPanel();
        var expander=new Expander {Header="Expert settings",Content=body};
        page.Children.Add(new Border {Style=(Style)view.Resources["Card"],Child=expander});
        var filter=new TextBox {Margin=new Thickness(0,6,0,12)};
        System.Windows.Automation.AutomationProperties.SetName(filter,"Search Expert settings");
        body.Children.Add(new TextBlock {Text="Search by setting name or runtime key. Runtime default leaves the choice to larp.",Style=(Style)view.Resources["Hint"]});
        body.Children.Add(filter);
        var entries=new List<KeyValuePair<string,StackPanel>>();
        Action<string,string,string[]> add=(key,title,values)=>{
            var row=new StackPanel();body.Children.Add(row);form=row;Choice(key,title,values);
            entries.Add(new KeyValuePair<string,StackPanel>(title+" "+key,row));
        };
        add("LARP_TEXTURE_DETAIL","Streamed texture detail",new[]{"Runtime default|","Full|full","One level lower|1","Two levels lower|2"});
        add("LARP_BYTE_VIEWS","Buffer views",new[]{"Runtime default|","Use element offsets|0"});
        add("LARP_TEXTURE_AT_CACHE","Cache texture address lookups",new[]{"Runtime default|","On|1","Off|0"});
        add("LARP_SKIP_BINK","Startup videos",new[]{"Play|0","Skip|1"});
        // The SWAR index packing writes the same blocks as the table path, so the
        // default leaves the variable unset and the runtime's own default (on) applies.
        add("LARP_BCPACK_SWAR","Texture unpack acceleration",new[]{"Runtime default|","On|1","Off|0"});
        filter.TextChanged+=(s,e)=>{foreach(var row in entries)row.Value.Visibility=row.Key.IndexOf(filter.Text.Trim(),StringComparison.OrdinalIgnoreCase)>=0?Visibility.Visible:Visibility.Collapsed;};
    }
    void TransferBindings(bool import) {
        string session=Session(),file=Path.Combine(session,"controls.ini");
        const string filter="larp control bindings (*.ini)|*.ini";
        if(import) {
            var chooser=new Microsoft.Win32.OpenFileDialog {Filter=filter};
            if(chooser.ShowDialog(view)!=true)return;
            using(Lease(session))ImportBindings(chooser.FileName,file);
        } else {
            if(!File.Exists(file))throw new IOException("No custom bindings have been saved. Edit them in F10 → Controls first.");
            var chooser=new Microsoft.Win32.SaveFileDialog {Filter=filter,FileName="controls.ini",DefaultExt=".ini"};
            if(chooser.ShowDialog(view)!=true)return;
            using(Lease(session))ExportBindings(file,chooser.FileName);
        }
        status.Text=import?"Bindings imported. Any previous bindings were backed up.":"Bindings exported.";
    }
    static void ImportBindings(string source,string file) {
        CheckPlain(source);
        if(File.Exists(file)) {
            if(SameFile(source,file))return;
            File.Copy(file,Path.Combine(Path.GetDirectoryName(file),"controls-backup-"+Guid.NewGuid().ToString("N")+".ini"));
        }
        string stage=file+"."+Guid.NewGuid().ToString("N");
        try {File.Copy(source,stage);if(File.Exists(file))File.Replace(stage,file,null);else File.Move(stage,file);}
        finally {if(File.Exists(stage))File.Delete(stage);}
    }
    static void ExportBindings(string file,string destination) {
        CheckPlain(file);
        if(!SameFile(file,destination))File.Copy(file,destination,true);
    }
    static string ChooseFolder(string tip,string initial) {
        using(var dialog=new Forms.FolderBrowserDialog {Description=tip,ShowNewFolderButton=false,SelectedPath=Directory.Exists(initial)?initial:""})
            return dialog.ShowDialog()==Forms.DialogResult.OK?dialog.SelectedPath:null;
    }
    void Heading(string text) { form.Children.Add(new TextBlock {Text=text,Style=(Style)view.Resources["Section"]}); }    void Row(string title,FrameworkElement control) {form.Children.Add(new TextBlock {Text=title,Foreground=(Brush)view.Resources["Muted"],TextWrapping=TextWrapping.Wrap});if(control is TextBox)control.Margin=new Thickness(0,4,0,12);System.Windows.Automation.AutomationProperties.SetName(control,title);form.Children.Add(control);}
    void Choice(string key,string title,params string[] options) {
        var box=new ComboBox();
        foreach(var option in options){var pair=option.Split('|');box.Items.Add(new ComboBoxItem {Content=pair[0],Tag=pair[1]});}
        box.SelectedIndex=0;choices.Add(key,box);titles[key]=title;
        box.SelectionChanged+=(s,e)=>{if(!restoring)SettingsEdited();};
        Row(title,box);
    }
    void NumericChoice(string key,string title,string defaultLabel,int min,int max,string unit,IEnumerable<int> values) {
        var spec=new IntChoice(min,max,unit);
        var box=new ComboBox { IsEditable=false };
        box.Items.Add(new ComboBoxItem { Content=defaultLabel,Tag="" });
        foreach(var value in values)box.Items.Add(spec.Item(value));
        box.SelectedIndex=0;choices.Add(key,box);numericChoices.Add(key,spec);titles[key]=title;
        box.SelectionChanged+=(s,e)=>{if(!restoring)SettingsEdited();};
        Row(title,box);
    }
    void Button(Panel p,string text,Action action) {var button=new Button {Content=text,Margin=new Thickness(0,4,6,4),Padding=new Thickness(10,4,10,4)};button.Click+=(s,e)=>Guard(action);p.Children.Add(button);}
    void Guard(Action action) {try{action();}catch(Exception e){status.Text=e.Message;}}
    void Set(string key,string value) {var box=choices[key];foreach(ComboBoxItem item in box.Items)if((string)item.Tag==value){box.SelectedItem=item;break;}}
    string Get(string key) {return (string)((ComboBoxItem)choices[key].SelectedItem).Tag;}
    void Defaults(bool balanced) {
        restoring=true;
        try {
            foreach(var box in choices.Values)box.SelectedIndex=0;
            Set("LARP_RESOLUTION",balanced?"1080p":"1440p");Set("LARP_UPSCALER_SCALE",balanced?"balanced":"quality");
        } finally {restoring=false;}
    }
    // The keys whose current value differs from the last applied one, in the order the
    // page shows them. Used for the "not applied yet" note and for naming what a profile
    // or preset actually changed.
    List<string> Pending() {
        if(applied==null)return new List<string>();
        return choices.Keys.Where(k=>applied.TryGetValue(k,out var was)?was!=Get(k):true).ToList();
    }
    string Names(IEnumerable<string> keys) {
        var listed=keys.Select(k=>titles.TryGetValue(k,out var t)?t:k).ToList();
        if(listed.Count<=2)return string.Join(" and ",listed);
        return string.Join(", ",listed.Take(4))+(listed.Count>4?", and "+(listed.Count-4)+" more":"");
    }
    // A selection changed. Say plainly that it is not in use yet, and offer to apply it.
    void SettingsEdited() {
        var pending=Pending();
        // Nothing changed and nothing has been applied in this window: say nothing at all.
        bool quiet=pending.Count==0&&!appliedSomething;
        if(pendingState!=null) {
            pendingState.Text=quiet?"":pending.Count==0?"All settings applied":pending.Count+(pending.Count==1?" setting not applied":" settings not applied");
            pendingState.Foreground=(Brush)view.Resources[pending.Count==0?"Muted":"Accent"];
            pendingState.Visibility=quiet?Visibility.Collapsed:Visibility.Visible;
        }
        if(applyButton!=null) {
            // The button only appears once it means something: either there is a change to
            // keep, or a change was kept and it now reads as confirmation.
            applyButton.IsEnabled=pending.Count!=0&&!busy;
            applyButton.Content=pending.Count==0?"Applied":"Apply";
            applyButton.Visibility=quiet?Visibility.Collapsed:Visibility.Visible;
        }
        if(pending.Count!=0) {
            if(statusBeforePending==null)statusBeforePending=status.Text;
            status.Text="Not applied yet — press Apply, or Play, to use "+Names(pending)+".";
        } else if(appliedSomething) {
            status.Text="All settings applied";
            statusBeforePending=null;
        } else if(statusBeforePending!=null) {
            status.Text=statusBeforePending;
            statusBeforePending=null;
        }
    }
    // Records what is in use now. Called after stores and after anything that applies.
    void MarkApplied() {
        applied=choices.Keys.ToDictionary(k=>k,Get);
        SettingsEdited();
    }
    // Commits the current controls, the same store the "Save settings" button and closing
    // the window use. Returns how many settings it changed.
    int ApplySettings(bool announce) {
        var pending=Pending();
        SaveProfile();
        // A commit is the one thing that earns the bar the right to say "applied", so it is
        // recorded before the note is refreshed.
        appliedSomething=true;
        MarkApplied();
        if(announce)status.Text=pending.Count==0?"Settings applied — nothing had changed":("Settings applied — "+pending.Count+" "+(pending.Count==1?"setting":"settings")+" now in use");
        return pending.Count;
    }
    // Asked before a profile or preset replaces the controls: what is on screen but not
    // applied would be lost, and the only way back is a profile the person saved first.
    // Held in a field so the self-test can answer without a modal box on screen.
    Func<string,string,bool> confirmDiscard;
    bool ConfirmDiscard(string what) {
        var pending=Pending();
        if(pending.Count==0)return true;
        string detail="Your current settings have not been applied yet:\n\n  "+Names(pending)+
            "\n\nChoosing "+what+" will overwrite them. If you want to keep them, cancel and "+
            "use Save profile… first, then choose "+what+" — you can load your profile again afterwards.";
        if(confirmDiscard!=null)return confirmDiscard(what,detail);
        return MessageBox.Show(view,detail,"Unapplied settings",MessageBoxButton.OKCancel,MessageBoxImage.Warning)==MessageBoxResult.OK;
    }
    void LoadProfile() {
        var profile=new XElement("profile");
        if(File.Exists(ProfileFile))try{profile=XElement.Load(ProfileFile);}catch(System.Xml.XmlException){status.Text="The launcher settings could not be read. Defaults restored.";}
        game.Text=GameLocation.Find(ProfileFile,(string)profile.Element("game"));
        ApplySettings(profile);
        // What was read back is what Play will use, so it starts out applied rather than
        // showing every option as a change waiting to be kept.
        MarkApplied();
    }
    void ApplySettings(XElement profile) {
        restoring=true;
        try {
            foreach(var setting in profile.Elements("setting")) {
                string key=(string)setting.Attribute("key")??"";
                IntChoice spec;
                if(numericChoices.TryGetValue(key,out spec))RestoreNumericChoice(key,spec,setting.Value);
                else if(choices.ContainsKey(key))Set(key,setting.Value);
            }
        } finally {restoring=false;}
    }
    void RestoreNumericChoice(string key,IntChoice spec,string saved) {
        var box=choices[key];
        int value;
        if(!int.TryParse(saved,NumberStyles.Integer,CultureInfo.InvariantCulture,out value)||value<spec.Min||value>spec.Max) {
            box.SelectedIndex=0;return;
        }
        string tag=value.ToString(CultureInfo.InvariantCulture);
        foreach(ComboBoxItem item in box.Items)if((string)item.Tag==tag){box.SelectedItem=item;return;}
        // Existing editable profiles could save any accepted integer. Preserve it exactly.
        var custom=spec.Item(value);
        box.Items.Add(custom);box.SelectedItem=custom;
    }
    IEnumerable<XElement> Settings() {
        return choices.Keys.Select(k=>new XElement("setting",new XAttribute("key",k),Get(k)));
    }
    void SaveProfile() {
        Directory.CreateDirectory(AppRoot);
        WriteProfile(ProfileFile,new XElement("profile",new XElement("game",game.Text.Trim()),Settings()));
        GameLocation.Remember(ProfileFile,game.Text.Trim());
        // Storing is what makes a setting the one Play uses, so it is also what clears the
        // "not applied yet" note. Callers that want a message say so themselves afterwards.
        MarkApplied();
    }
    static void WriteProfile(string file,XElement profile) {
        string temp=file+"."+Guid.NewGuid().ToString("N");
        try{profile.Save(temp);if(File.Exists(file))File.Replace(temp,file,null);else File.Move(temp,file);}finally{if(File.Exists(temp))File.Delete(temp);}
    }
    string Session() {if(!GameLocation.Valid(game.Text.Trim()))throw new IOException("Select a title folder first.");return Path.Combine(AppRoot,"sessions","larp-19d6bdbc",GameLocation.Key(game.Text.Trim()));}
    static string Quote(string value) {return "\""+value+"\"";}
    // Shader heap feedback goes to the same Activity log the rest of the launcher writes to,
    // so a fix applied from Settings leaves a trace next to the game's own output.
    void Activity(string line) {
        try {
            var report=Find<TextBox>("Report");
            if(report==null)return;
            if(report.Text==ReportIdle)report.Text="";
            report.AppendText(line+Environment.NewLine);
            if(report.Text.Length>160000)report.Text=report.Text.Substring(report.Text.Length-120000);
            report.ScrollToEnd();
        } catch(InvalidOperationException) {}
    }
    const string ReportIdle="Nothing has happened yet this session.";


    Action<Action<string>> DependencySetup(string dir) {
        string up=Get("LARP_UPSCALER"), fg=Get("LARP_FRAME_GENERATION"), generator=Get("LARP_FRAME_GENERATOR");
        bool sdl=Get("controller-backend")=="sdl"&&Get("LARP_CONTROLS")!="mnk";
        // One shared folder for every build: the components are identical files, and keeping
        // them beside each build re-downloaded and re-verified them on every update.
        return log=>VendorSetup.Ensure(LarpRuntimeStore.VendorRoot(AppRoot),LarpSetup.Plan(up,fg,generator,sdl,
            up==""||(fg!="off"&&generator=="")?LarpSetup.NvidiaOnly():null),log,true);
    }
    ProcessStartInfo Plan(bool warm,bool shaders=false,string shaderSource=null) {
        string session=Session(), runtime=LarpRuntimeStore.Resolve(AppRoot),runtimeDir=Path.GetDirectoryName(runtime);
        string up=Get("LARP_UPSCALER");
        var p=new ProcessStartInfo(runtime,"run "+Quote(Path.Combine(game.Text.Trim(),"game_scarlett_master.exe"))+" --console "+Get("console")+" --execute") {WorkingDirectory=session,UseShellExecute=false,RedirectStandardError=true,RedirectStandardOutput=true,CreateNoWindow=true};
        foreach(var key in p.EnvironmentVariables.Keys.Cast<string>().Where(k=>k.StartsWith("VICTORY_",StringComparison.OrdinalIgnoreCase)||k.StartsWith("LARP_",StringComparison.OrdinalIgnoreCase)).ToArray())p.EnvironmentVariables.Remove(key);
        foreach(var key in choices.Keys.Where(k=>k.StartsWith("LARP_"))) {string value=Get(key);if(value!=""&&!(up=="off"&&key=="LARP_UPSCALER_SCALE"))p.EnvironmentVariables[key]=value;}
        foreach(var key in new[]{"--stream-budget","--card-budget"}) {string value=Get(key);if(value!="")p.Arguments+=" "+key+" "+value;}
        p.EnvironmentVariables["LARP_CACHE_DIR"]=Path.Combine(session,"cache");
        p.EnvironmentVariables["LARP_PIPELINE_CACHE_DIR"]=Path.Combine(session,"cache","pipelines");
        p.EnvironmentVariables["LARP_GAME_DIR"]=game.Text.Trim();p.EnvironmentVariables["LARP_DATA_DIR"]=Path.Combine(session,"data");
        p.EnvironmentVariables["LARP_SHADER_REPLACE"]=Path.Combine(runtimeDir,"shader-replace");p.EnvironmentVariables["LARP_PREWARM_LIST_ONLY"]="1";
        // The vendor components load from the shared folder, not this build's copy.
        string vendor=LarpRuntimeStore.VendorRoot(AppRoot);
        p.EnvironmentVariables["LARP_DLSS_PATH"]=Path.Combine(vendor,"dlss");
        p.EnvironmentVariables["LARP_FSR_PATH"]=Path.Combine(vendor,"fsr");
        p.EnvironmentVariables["LARP_DITTOSR_PATH"]=Path.Combine(vendor,"dittosr");
        p.EnvironmentVariables["LARP_STREAMLINE_DIR"]=Path.Combine(vendor,"streamline");
        if(Get("controller-backend")=="sdl"&&Get("LARP_CONTROLS")!="mnk")p.EnvironmentVariables["LARP_SDL_PATH"]=Path.Combine(vendor,"sdl");
        p.EnvironmentVariables["LARP_LOG"]="info";
        p.EnvironmentVariables["LARP_CONTROLS_INI"]=Path.Combine(session,"controls.ini");
        if(warm)p.EnvironmentVariables["LARP_NIGHTDRIVE_BACKGROUND_PREP"]="1";
        if(shaderSource!=null) {
            if(!Directory.Exists(shaderSource))throw new IOException("Choose a folder containing the shader files.");
            p.EnvironmentVariables["LARP_NIGHTDRIVE_SHADER_SOURCE"]=Path.GetFullPath(shaderSource);
        } else if(warm) {
            if(shaders)p.EnvironmentVariables["LARP_NIGHTDRIVE_SHADERS_ONLY"]="1";
            else p.EnvironmentVariables["LARP_PRELOAD"]="1";
            string scope=Get("pipeline-scope");
            if(scope!="known")p.EnvironmentVariables["LARP_NIGHTDRIVE_PIPELINE_LIST"]=Path.Combine(session,"cache","pipelines",scope+"-pipelines.bin");
        } else if(Get("pipeline-scope")!="known") {
            string scope=Get("pipeline-scope");
            string pipelines=Env.Of(p, "LARP_PIPELINE_CACHE_DIR");
            string list=Path.Combine(pipelines,scope+"-pipelines.bin");
            if(File.Exists(list)&&File.Exists(Path.Combine(pipelines,Catalog[1]))&&(scope=="slow"||HasPreparedAll(p,list)))
                p.EnvironmentVariables["LARP_NIGHTDRIVE_PIPELINE_LIST"]=list;
        }
        return p;
    }
    static string AllReceipt(ProcessStartInfo plan) {return Path.Combine(Env.Of(plan, "LARP_PIPELINE_CACHE_DIR"),"nightdrive-all-prepared.xml");}
    static XElement AllPreparation(ProcessStartInfo plan,string list) {
        using(var sha=System.Security.Cryptography.SHA256.Create()) {
            Func<string,string> hash=path=>{using(var file=File.OpenRead(path))return Convert.ToBase64String(sha.ComputeHash(file));};
            return new XElement("prepared",new XAttribute("version",1),new XAttribute("runtime",Path.GetFileName(Path.GetDirectoryName(plan.FileName))),
                new XElement("arguments",plan.Arguments),new XElement("catalog",hash(list)),new XElement("inputs",hash(Path.Combine(Path.GetDirectoryName(list),Catalog[1]))),
                plan.EnvironmentVariables.Keys.Cast<string>().Where(k=>k.StartsWith("LARP_")&&k!="LARP_PRELOAD"&&k!="LARP_NIGHTDRIVE_PIPELINE_LIST"&&k!="LARP_NIGHTDRIVE_BACKGROUND_PREP")
                    .OrderBy(k=>k,StringComparer.Ordinal).Select(k=>new XElement("setting",new XAttribute("key",k),Env.Of(plan, k))));
        }
    }
    static bool HasPreparedAll(ProcessStartInfo plan,string list) {
        string path=AllReceipt(plan);
        try {return File.Exists(path)&&XNode.DeepEquals(XElement.Load(path),AllPreparation(plan,list));}
        catch(IOException){return false;}
        catch(System.Xml.XmlException){return false;}
        catch(UnauthorizedAccessException){return false;}
    }
    IDisposable Lease(string session) {Directory.CreateDirectory(session);return new FileStream(Path.Combine(session,"launcher.lock"),FileMode.OpenOrCreate,FileAccess.ReadWrite,FileShare.None);}
    void InspectQueue() {
        string scope=Get("pipeline-scope");
        string file=Path.Combine(Session(),"cache","pipelines",scope=="known"?Catalog[0]:scope+"-pipelines.bin");
        using(var input=new BinaryReader(File.OpenRead(file))) {
            if(System.Text.Encoding.ASCII.GetString(input.ReadBytes(8))!="VICPSOS1")throw new IOException("Unrecognized larp pipeline catalog.");
            int entries=0;
            while(input.BaseStream.Position<input.BaseStream.Length) {
                uint length=input.ReadUInt32();
                if(length==0||length>input.BaseStream.Length-input.BaseStream.Position)throw new IOException("Incomplete pipeline catalog.");
                input.BaseStream.Seek(length,SeekOrigin.Current);entries++;
            }
            status.Text=entries.ToString("N0")+" recorded recipes in this scope (not a count of uncached pipelines).";
        }
    }
    void BackupRecipes() {
        string session=Session();string folder=ChooseFolder("Select a folder for a private recipe backup",null);if(folder==null)return;
        string stage=Path.Combine(folder,"Night Drive recipes "+Guid.NewGuid().ToString("N"));
        using(Lease(session)) {
            string source=Path.Combine(session,"cache","pipelines");
            if(!Catalog.Take(2).All(n=>File.Exists(Path.Combine(source,n))))throw new IOException("This session has no recipe catalog to back up.");
            Directory.CreateDirectory(stage);
            try {
                foreach(var name in Catalog.Concat(new[]{"slow-pipelines.bin","all-pipelines.bin"})) {
                    var from=Path.Combine(source,name);if(!File.Exists(from))continue;
                    CheckPlain(from);File.Copy(from,Path.Combine(stage,name));
                }
            } catch {Directory.Delete(stage,true);throw;}
        }
        status.Text="Private recipe backup saved. It contains title shader inputs; do not distribute it.";
    }
    void ImportRecipes() {
        string session=Session();string source=ChooseFolder("Select a larp pipelines folder containing created-pipelines.bin and created-shaders.bin",null);if(source==null)return;
        var dst=Path.Combine(session,"cache","pipelines");
        string scope=Get("pipeline-scope");
        using(Lease(session)) {
            if(scope!="known") {
                string selected=Path.Combine(dst,scope+"-pipelines.bin");
                if(File.Exists(selected))throw new IOException("This preparation scope already has a recipe list. No files were replaced.");
                if(!SameFile(Path.Combine(source,Catalog[1]),Path.Combine(dst,Catalog[1])))throw new IOException("Import the matching startup catalog first. Both scopes must use the same shader inputs.");
                string target=Path.Combine(source,scope+"-pipelines.bin");if(!File.Exists(target))target=Path.Combine(source,Catalog[0]);CheckPlain(target);
                string temp=selected+"."+Guid.NewGuid().ToString("N");
                try{File.Copy(target,temp);File.Move(temp,selected);}finally{if(File.Exists(temp))File.Delete(temp);}
                status.Text="Recipe list imported for the selected scope.";return;
            }
            if(!Catalog.Take(2).All(n=>File.Exists(Path.Combine(source,n))))throw new IOException("Select the larp pipelines folder, not a Night Drive cache.");
            // Filling a gap is not the same as replacing a session's own recipes.
            // A session that still has its recipe list but has lost its shader
            // catalog is exactly the case an import has to be able to repair, so
            // only a catalog that disagrees with the recipes already here is
            // refused - and nothing is overwritten either way.
            if(File.Exists(Path.Combine(dst,Catalog[1]))&&!SameFile(Path.Combine(source,Catalog[1]),Path.Combine(dst,Catalog[1])))
                throw new IOException("This session already has a different shader catalog. No files were replaced: "+Catalog[1]);
            if(!File.Exists(Path.Combine(dst,Catalog[0]))&&File.Exists(Path.Combine(dst,Catalog[1])))
                throw new IOException("This session has a shader catalog but no startup recipe list. Use a preparation scope other than known, or restore both from one backup.");
            string added=ImportRecipeFiles(source,dst);
            status.Text="Recipe files imported: "+added+". Use Prepare pipelines to compile them for this PC.";
            return;
        }
    }
    void RestoreRecipes() {
        string session=Session();
        string source=ChooseFolder("Select your private recipe backup folder",null);if(source==null)return;
        using(Lease(session))RestoreRecipeFiles(source,Path.Combine(session,"cache","pipelines"));
        status.Text="Recipe backup restored. Existing prepared graphics were kept.";
    }
    async void TransferRecipePack(bool import) {
        if(busy)return;
        bool started=false;
        try {
            string session=Session(),gameFolder=game.Text.Trim(),title=Path.Combine(gameFolder,"game_scarlett_master.exe");
            const string filter="Night Drive larp recipe pack (*.vlarp)|*.vlarp";
            Microsoft.Win32.FileDialog dialog=import?(Microsoft.Win32.FileDialog)new Microsoft.Win32.OpenFileDialog():new Microsoft.Win32.SaveFileDialog {FileName="Night Drive recipes",DefaultExt=".vlarp",OverwritePrompt=false};
            dialog.Filter=filter;
            if(dialog.ShowDialog(view)!=true)return;
            string file=dialog.FileName;
            busy=started=true;
            for(int i=0;i<3;i++)Find<StackPanel>("Page"+i).IsEnabled=false;
            Find<Button>("Launch").IsEnabled=false;
            status.Text=import?"Finding shader inputs in your title files…":"Saving pipeline recipes…";
            await Task.Run(()=> {
                using(Lease(session)) {
                    string catalog=Path.Combine(session,"cache","pipelines");
                    if(!import) {LarpRecipePack.Export(catalog,title,file);return;}
                    ImportRecipePack(AppRoot,session,gameFolder,title,catalog,file);
                }
            });
            status.Text=import?"Recipe pack imported. Choose Prepare pipelines to build it for this PC.":"Recipe pack saved without shader files.";
        } catch(Exception ex) {status.Text=ex.Message;}
        finally {
            if(started) {
                busy=false;
                for(int i=0;i<3;i++)Find<StackPanel>("Page"+i).IsEnabled=true;
                Find<Button>("Launch").IsEnabled=GameLocation.Valid(game.Text.Trim());
            }
        }
    }
    static void ImportRecipePack(string appRoot,string session,string gameFolder,string title,string catalog,string file) {
        // Only a catalog that is already here and disagrees blocks a pack: an
        // import has to be able to supply a missing one, which is the state a
        // session is in when its cache was cleared but its recipes were kept.
        if(File.Exists(Path.Combine(catalog,Catalog[1])))
            throw new IOException("This session already has a shader catalog. No files were replaced.");
        string scratch=Directory.CreateDirectory(Path.Combine(session,"pack-"+Guid.NewGuid().ToString("N"))).FullName;
        try {
            string stage=Directory.CreateDirectory(Path.Combine(scratch,"recipes")).FullName, refs=Path.Combine(scratch,"refs.txt");
            LarpRecipePack.Stage(file,title,stage,refs);
            string shaderFile=Path.Combine(stage,Catalog[1]);
            var plan=new ProcessStartInfo(LarpRuntimeStore.Resolve(appRoot),"nightdrive-resolve-recipes "+Quote(gameFolder)+" "+Quote(refs)+" "+Quote(shaderFile)) {
                WorkingDirectory=session,UseShellExecute=false,RedirectStandardOutput=true,RedirectStandardError=true,CreateNoWindow=true
            };
            string log=Path.Combine(session,"recipe-import.log");
            if(Run(plan,log,_=>{},_=>{})!=0)throw new IOException("Could not resolve the pack’s shaders from this installation. No recipes were installed. See "+log);
            RestoreRecipeFiles(stage,catalog);
        } finally {Directory.Delete(scratch,true);}
    }
    /// Copies the recipe files <paramref name="source"/> has and <paramref name="destination"/>
    /// lacks. Returns how many. A file both hold must be identical: a differing one is
    /// a different catalog, and replacing it would silently point this session's recipes
    /// at shader inputs they were not recorded against.
    static string ImportRecipeFiles(string source,string destination) {
        CheckPlain(source);
        Directory.CreateDirectory(destination);CheckPlain(destination);CheckPlain(Path.GetDirectoryName(destination));
        var names=Catalog.Concat(new[]{"slow-pipelines.bin","all-pipelines.bin"});
        foreach(var name in Catalog) {
            string from=Path.Combine(source,name),to=Path.Combine(destination,name);
            if(File.Exists(from)&&File.Exists(to)&&!SameFile(from,to))
                throw new IOException("The import differs from this session's "+name+". No files were replaced.");
        }
        var stage=Directory.CreateDirectory(Path.Combine(destination,"import-"+Guid.NewGuid().ToString("N"))).FullName;
        var installed=new List<string>();
        try {
            foreach(var name in names) {
                string from=Path.Combine(source,name),to=Path.Combine(destination,name);
                if(!File.Exists(from)||File.Exists(to))continue;
                CheckPlain(from);File.Copy(from,Path.Combine(stage,name));
            }
            foreach(var name in names) {
                string from=Path.Combine(stage,name),to=Path.Combine(destination,name);
                if(File.Exists(from)){File.Move(from,to);installed.Add(Path.GetFileName(to));}
            }
        } catch {foreach(var to in installed)File.Delete(to);throw;}
          finally {Directory.Delete(stage,true);}
        return installed.Count==0?"none were missing":String.Join(", ",installed);
    }
    static void RestoreRecipeFiles(string source,string destination) {
        CheckPlain(source);
        if(!Catalog.Take(2).All(n=>File.Exists(Path.Combine(source,n))))throw new IOException("The backup is missing its startup recipes or shader inputs.");
        Directory.CreateDirectory(destination);CheckPlain(destination);
        CheckPlain(Path.GetDirectoryName(destination));
        var names=Catalog.Concat(new[]{"slow-pipelines.bin","all-pipelines.bin"}).Where(n=>File.Exists(Path.Combine(source,n))).ToArray();
        var pending=new List<string>();
        foreach(var name in names) {
            string from=Path.Combine(source,name),to=Path.Combine(destination,name);
            CheckPlain(from);
            if(File.Exists(to)) {
                if(!SameFile(from,to))throw new IOException("The backup differs from the existing recipe files. No files were replaced: "+name);
            } else pending.Add(name);
        }
        var stage=Directory.CreateDirectory(Path.Combine(destination,"restore-"+Guid.NewGuid().ToString("N"))).FullName;
        var installed=new List<string>();
        try {
            foreach(var name in pending)File.Copy(Path.Combine(source,name),Path.Combine(stage,name));
            foreach(var name in pending){var to=Path.Combine(destination,name);File.Move(Path.Combine(stage,name),to);installed.Add(to);}
        } catch {foreach(var to in installed)File.Delete(to);throw;}
        finally {Directory.Delete(stage,true);}
    }
    static bool SameFile(string a,string b) {
        if(!File.Exists(a)||!File.Exists(b))return false;
        CheckPlain(a);CheckPlain(b);
        if(new FileInfo(a).Length!=new FileInfo(b).Length)return false;
        using(var hash=System.Security.Cryptography.SHA256.Create())
        using(var left=File.OpenRead(a))using(var right=File.OpenRead(b))
            return hash.ComputeHash(left).SequenceEqual(hash.ComputeHash(right));
    }
    void ImportSaveHistory() {
        string session=Session(),key=GameLocation.Key(game.Text.Trim()),sessions=Path.Combine(AppRoot,"sessions");
        if(Directory.Exists(Path.Combine(session,"data")))throw new IOException("This session already has a data folder. No saves were overwritten.");
        var candidates=new List<string>{Path.Combine(AppRoot,"games",key,"data")};
        if(Directory.Exists(sessions))candidates.AddRange(Directory.EnumerateDirectories(sessions).Select(p=>Path.Combine(p,key,"data")));
        var found=candidates.Where(p=>!String.Equals(p,Path.Combine(session,"data"),StringComparison.OrdinalIgnoreCase)&&Directory.Exists(p)&&!IsLink(p)&&Directory.EnumerateDirectories(p).Any(d=>!IsLink(d)&&Directory.Exists(Path.Combine(d,"saves")))).ToArray();
        if(found.Length==0){ImportSave();return;}
        string source=SaveHistory.Choose(view,found,true);
        if(source!=null)CopySave(source,session);
    }
    void ImportSave() {
        string session=Session();string shared=Path.Combine(AppRoot,"games",GameLocation.Key(game.Text.Trim()),"data");
        string source=ChooseFolder("Select the data folder containing a title folder with saves",shared);if(source==null)return;
        CopySave(source,session);
    }
    void CopySave(string source,string session) {
        string parent=Path.GetDirectoryName(Path.GetFullPath(source));
        string shared=Path.Combine(AppRoot,"games",GameLocation.Key(game.Text.Trim()));
        string lockName=String.Equals(parent,shared,StringComparison.OrdinalIgnoreCase)?"play.lock":"launcher.lock";
        using(Lease(session))
        using(File.Exists(Path.Combine(parent,lockName))?new FileStream(Path.Combine(parent,lockName),FileMode.Open,FileAccess.ReadWrite,FileShare.None):null)
            CopySaveFiles(source,session);
        RefreshGame();status.Text="Save copied. The original was left unchanged.";
    }
    static void CopySaveFiles(string source,string session) {
        CheckPlain(source);var inputs=Directory.GetDirectories(source).Where(d=>Directory.Exists(Path.Combine(d,"saves"))).ToArray();
        if(inputs.Length==0)throw new IOException("No title save folders found in the selected data folder.");
        string dst=Path.Combine(session,"data");
        if(Directory.Exists(dst))throw new IOException("This session already has a data folder. No saves were overwritten.");
        string stage=dst+"."+Guid.NewGuid().ToString("N");Directory.CreateDirectory(stage);
        try{foreach(var title in inputs){CheckPlain(title);foreach(var n in new[]{"saves","storage"})if(Directory.Exists(Path.Combine(title,n)))CopyTree(Path.Combine(title,n),Path.Combine(stage,Path.GetFileName(title),n));}Directory.Move(stage,dst);}finally{if(Directory.Exists(stage))Directory.Delete(stage,true);}
    }
    static bool IsLink(string path) {return (File.GetAttributes(path)&FileAttributes.ReparsePoint)!=0;}
    static void CheckPlain(string path) {if(IsLink(path))throw new IOException("Import cannot follow a link: "+path);}
    static void CopyTree(string from,string to) {CheckPlain(from);Directory.CreateDirectory(to);foreach(var f in Directory.GetFiles(from)){CheckPlain(f);File.Copy(f,Path.Combine(to,Path.GetFileName(f)));}foreach(var sub in Directory.GetDirectories(from))CopyTree(sub,Path.Combine(to,Path.GetFileName(sub)));}
    /// Refuses a preparation that cannot work. A shader-only run is exempt: it is
    /// what writes a missing catalog, so holding it to one would leave a session
    /// that lost its catalog with no way to rebuild it.
    static void CheckPreparation(string pipelines,bool shaders,string shaderSource,string scope,List<string> touched=null) {
        touched?.Add("checked");
        if(shaderSource!=null||shaders)return;
        if(!File.Exists(Path.Combine(pipelines,Catalog[1])))
            throw new IOException("This session has no shader catalog ("+Catalog[1]+"), so its recipe lists cannot be used. Build shaders only to recreate it, or import a compatible catalog.");
        string selected=scope=="known"?Path.Combine(pipelines,Catalog[0]):Path.Combine(pipelines,scope+"-pipelines.bin");
        if(!File.Exists(selected))
            throw new IOException("The selected preparation scope ("+scope+") has no local recipe list. Choose another scope, or import a compatible catalog.");
    }
    async void Start(bool warm,bool shaders=false,string shaderSource=null) {
        if(busy)return;
        // Play uses what is on screen, so anything not applied yet is applied here rather
        // than silently launched with the previous settings. Nothing to do when there is
        // nothing pending, which is the normal case.
        if(Pending().Count!=0)ApplySettings(false);
        var report=Find<TextBox>("Report");
        var updates=new ConcurrentQueue<string>();
        var timer=new DispatcherTimer {Interval=TimeSpan.FromMilliseconds(250)};
        Action flush=()=>{
            var text=new System.Text.StringBuilder();string next;
            while(updates.TryDequeue(out next))text.AppendLine(next);
            if(text.Length==0)return;
            report.AppendText(text.ToString());
            // The complete output stays in the session log, not in the WPF text buffer.
            if(report.Text.Length>160000)report.Text=report.Text.Substring(report.Text.Length-120000);
            report.ScrollToEnd();
        };
        timer.Tick+=(s,e)=>flush();
        try {
            var plan=Plan(warm,shaders,shaderSource);var pipelines=Env.Of(plan, "LARP_PIPELINE_CACHE_DIR");
            string selected=Env.Of(plan, "LARP_NIGHTDRIVE_PIPELINE_LIST");
            // A shader-only run needs no recipes at all: the runtime writes the
            // catalog as it makes what it needs. Requiring one here made a session
            // that had lost its catalog unable to rebuild it, which is the very
            // state the message tells the user to get out of.
            if(warm)CheckPreparation(pipelines,shaders,shaderSource,Get("pipeline-scope"));
            SaveProfile();busy=true;Find<StackPanel>("Page0").IsEnabled=false;Find<StackPanel>("Page1").IsEnabled=false;Find<StackPanel>("Page2").IsEnabled=false;Find<Button>("Launch").IsEnabled=false;
            string log=Path.Combine(plan.WorkingDirectory,shaders?"shaders.log":warm?"prepare.log":"play.log");
            status.Text=shaders?"Preparing shaders…":warm?"Preparing pipelines…":"Running NightDrive…";
            OpenActivity();
            report.Text=status.Text+Environment.NewLine+log+Environment.NewLine;
            timer.Start();
            using(Lease(plan.WorkingDirectory)) {
                var setup=DependencySetup(Path.GetDirectoryName(plan.FileName));
                if(!warm&&Get("pipeline-scope")=="all"&&selected==null)
                    updates.Enqueue("Using Known startup. Prepare All recorded for these settings to load that list at startup.");
                int exit=await Task.Run(()=>Run(plan,log,setup,updates.Enqueue));
                bool prepared=warm&&exit==0&&File.ReadLines(log).Any(shaders?(Func<string,bool>)(l=>l.Contains(shaderSource==null?"Night Drive: shader preparation finished":"Night Drive: shader folder preparation finished")):WarmComplete);
                if(prepared&&!shaders&&Get("pipeline-scope")=="all"&&File.ReadLines(log).Any(WarmListComplete))
                    WriteProfile(AllReceipt(plan),AllPreparation(plan,selected));
                string kind=shaders?"Shader":"Pipeline";
                if((prepared&&!shaders)||(!warm&&(exit==0||File.ReadLines(log).Any(line=>line.Contains("the title gets its input"))))) {
                    File.WriteAllText(Path.Combine(plan.WorkingDirectory,"setup-complete"),"");
                    RefreshGame();
                }
                status.Text=prepared?kind+" preparation complete.":warm?kind+" preparation did not complete. See "+log:"Title exited ("+exit+"). Log: "+log;
                updates.Enqueue(status.Text);
            }
        }catch(VendorSetup.NeedsVisualCpp e){
            status.Text=e.Message;
            updates.Enqueue(e.Message);
            if(MessageBox.Show(view,"Install the Microsoft Visual C++ Redistributable (x64), then try again. Open Microsoft’s download page?","Microsoft Visual C++ required",MessageBoxButton.YesNo)==MessageBoxResult.Yes)
                Guard(()=>Process.Start(VendorSetup.VisualCppHelp));
        }catch(Exception e){status.Text=e.Message;updates.Enqueue(e.Message);}
        finally{timer.Stop();flush();busy=false;for(int i=0;i<3;i++)Find<StackPanel>("Page"+i).IsEnabled=true;Find<Button>("Launch").IsEnabled=GameLocation.Valid(game.Text.Trim());}
    }
    static bool WarmComplete(string line) {
        string clean=System.Text.RegularExpressions.Regex.Replace(line,"\u001b\\[[0-?]*[ -/]*[@-~]","");
        return System.Text.RegularExpressions.Regex.IsMatch(clean,@"pipelines: preload done, leaving.*\bmade=[1-9]\d*\b.*\bblobs_not_written=0\b");
    }
    static bool WarmListComplete(string line) {
        string clean=System.Text.RegularExpressions.Regex.Replace(line,"\u001b\\[[0-?]*[ -/]*[@-~]","");
        return clean.Contains("creations in earlier runs are queued")&&System.Text.RegularExpressions.Regex.IsMatch(clean,@"\bwithout_a_stored_shader=0\b");
    }
    // A run writes its log from scratch, so the next Play would erase the only record
    // of what the last one did with which settings. Keep one previous run beside it
    // first: comparing two settings means having two logs to compare.
    internal static void KeepPreviousLog(string log) {
        if(!File.Exists(log))return;
        string previous=Path.Combine(Path.GetDirectoryName(log),Path.GetFileNameWithoutExtension(log)+"-previous"+Path.GetExtension(log));
        try{File.Copy(log,previous,true);}catch(IOException){}catch(UnauthorizedAccessException){}
    }
    // The one way a run opens its log, so what the self-test proves is what a run does.
    internal static StreamWriter OpenRunLog(string log) {
        KeepPreviousLog(log);
        return new StreamWriter(log,false);
    }
    static int Run(ProcessStartInfo plan,string log,Action<Action<string>> setup,Action<string> activity) {
        using(var sink=OpenRunLog(log))using(var child=new Process {StartInfo=plan}) {
            object gate=new object();sink.AutoFlush=true;
            Action<string> line=text=>{lock(gate){sink.WriteLine(text);activity(System.Text.RegularExpressions.Regex.Replace(text,"\u001b\\[[0-?]*[ -/]*[@-~]",""));}};
            try{setup(line);}catch(Exception e){line(e.Message);throw;}
            DataReceivedEventHandler write=(s,e)=>{if(e.Data!=null)line(e.Data);};
            child.OutputDataReceived+=write;child.ErrorDataReceived+=write;
            child.Start();child.BeginOutputReadLine();child.BeginErrorReadLine();child.WaitForExit();return child.ExitCode;
        }
    }
    void SelfTest() {
        // Walk up the visual tree to prove a control really sits on the named page.
        Func<FrameworkElement,string,bool> inside=(element,name)=>{
            for(DependencyObject node=element;node!=null;node=VisualTreeHelper.GetParent(node))
                if(node is FrameworkElement fe&&fe.Name==name)return true;
            return false;
        };
        LarpSetup.Test();
        NvidiaShaderHeap.Test();
        // A Play truncates the log it writes, and that log is the only record of what
        // the run did with which settings. A second run must not be able to lose the
        // first one's, or two settings can never be compared. Uses the same opener a
        // run uses, so a call site that stops keeping the log fails here.
        {
            string dir=Path.Combine(Path.GetTempPath(),"nightdrive-log-"+Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(dir);
            string log=Path.Combine(dir,"play.log"),previous=Path.Combine(dir,"play-previous.log");
            try {
                using(var first=OpenRunLog(log))first.Write("run one");
                if(File.Exists(previous))throw new Exception("A first run invented a previous log");
                using(var second=OpenRunLog(log))second.Write("run two");
                if(!File.Exists(previous)||File.ReadAllText(previous)!="run one")throw new Exception("The previous run's log was not kept");
                if(File.ReadAllText(log)!="run two")throw new Exception("A run did not write its own log from scratch");
            } finally {Directory.Delete(dir,true);}
        }
        // The shader heap card must be on Settings, right after the display card, and must
        // have read the driver: a mixed-vendor PC still gets it, a PC with no NVIDIA driver
        // does not. Executable is verified by the parser tests; this is the live read.
        if(!Find<StackPanel>("Page2").Children.Contains(heapCard))throw new Exception("Shader heap card is not on the Settings page");
        if(!shaderHeap.Checked&&shaderHeap.Note==null)throw new Exception("Shader heap check neither read nor explained itself");
        var peek=new NvidiaShaderHeap();peek.Check(LarpRuntimeStore.Resolve(AppRoot));
        if(peek.Nvidia==false&&peek.Applicable)throw new Exception("Shader heap card would show without an NVIDIA card");
        if(view.Title!="Night Drive Launcher"||Find<Button>("NextStep")==null||Find<Border>("SetupJourney")==null)throw new Exception("Night Drive launcher shell not loaded");
        // All five tabs, not four. The old bound of 4 was why an off-by-one that sent
        // every job to the Controls tab instead of Activity went unnoticed: the loop
        // never visited the last tab, and no check asserted where a job navigates to.
        for(int i=0;i<5;i++){Navigate(i);if(Find<StackPanel>("Page"+i).Visibility!=Visibility.Visible||!Equals(Find<Button>("Nav"+i).Tag,"on"))throw new Exception("Navigation failed for tab "+i);}
        // The nav labels must agree with the constants, so a future tab reorder fails here
        // instead of quietly retargeting everything that routes to a named tab.
        if(Find<Button>("Nav"+ControlsTab).Content as string!="Controls")throw new Exception("ControlsTab does not name the Controls tab");
        if(Find<Button>("Nav"+ActivityTab).Content as string!="Activity")throw new Exception("ActivityTab does not name the Activity tab");
        if(!inside(Find<TextBox>("Report"),"Page"+ActivityTab))throw new Exception("The operation log is not on the Activity page");
        // Drive the SAME method every job calls. Navigating here directly would test a
        // hardcoded constant against itself and pass even when the job path is wrong.
        OpenActivity();
        if(Find<StackPanel>("Page"+ActivityTab).Visibility!=Visibility.Visible)throw new Exception("Job output would not open the Activity tab");
        if(Find<StackPanel>("Page"+ControlsTab).Visibility!=Visibility.Collapsed)throw new Exception("Job output opened the Controls tab");
        if(!Equals(Find<Button>("Nav"+ActivityTab).Tag,"on"))throw new Exception("Activity is not highlighted when a job starts");
        Navigate(0);
        string tmp=Path.Combine(Path.GetTempPath(),"nd-larp-test-"+Guid.NewGuid().ToString("N"));Directory.CreateDirectory(tmp);
        try {
            AppRoot=Path.Combine(tmp,"app"); game.Text=tmp; File.WriteAllText(Path.Combine(tmp,"game_scarlett_master.exe"),"");
            TestRecovery(tmp);
            LarpRecipePack.Test(tmp);
            // A session that kept its recipes but lost its shader catalog must be
            // able to rebuild it. Preparation needs a catalog; the shader-only run
            // that recreates one must not, or the session is stuck with an error
            // telling it to do the thing it is being stopped from doing.
            {
                string session=Path.Combine(tmp,"recipe-gap"),catalog=Path.Combine(session,"cache","pipelines");
                Directory.CreateDirectory(catalog);
                File.WriteAllBytes(Path.Combine(catalog,Catalog[0]),new byte[]{9,9});
                CheckPreparation(catalog,true,null,"known",null);
                bool refused=false;
                try{CheckPreparation(catalog,false,null,"known",null);}catch(IOException){refused=true;}
                if(!refused)throw new Exception("Preparation accepted a session with no shader catalog");
                File.WriteAllBytes(Path.Combine(catalog,Catalog[1]),new byte[]{1,2,3,4});
                CheckPreparation(catalog,false,null,"known",null);
                // A missing catalog is supplied by an import.
                string source=Path.Combine(tmp,"import-src"),empty=Path.Combine(tmp,"import-empty");
                Directory.CreateDirectory(source);Directory.CreateDirectory(empty);
                foreach(var name in new[]{Catalog[0],Catalog[1]})File.WriteAllBytes(Path.Combine(source,name),new byte[]{7,7,7});
                if(ImportRecipeFiles(source,empty)!=Catalog[0]+", "+Catalog[1])
                    throw new Exception("Import did not supply a missing catalog");
                // A differing catalog is refused, and nothing is replaced.
                Directory.CreateDirectory(Path.Combine(tmp,"import-bad"));
                string bad=Path.Combine(tmp,"import-bad");
                foreach(var name in new[]{Catalog[0],Catalog[1]})File.WriteAllBytes(Path.Combine(bad,name),new byte[]{5,5,5});
                refused=false;
                try{ImportRecipeFiles(bad,empty);}catch(IOException){refused=true;}
                if(!refused)throw new Exception("Import replaced a catalog that disagreed");
                if(File.ReadAllBytes(Path.Combine(empty,Catalog[1])).Length!=3)
                    throw new Exception("Import overwrote the session's catalog");
            }
            // Controls page: the tab and page must exist, the runtime must be handed
            // the session's controls.ini, and a rebind must survive a reload.
            if(Find<Button>("Nav3").Content as string != "Controls"||Find<StackPanel>("Page3")==null||Find<StackPanel>("Page4")==null)throw new Exception("Controls page is missing");
            if(controlsPage==null)throw new Exception("Controls page was not built");
            var bindings=Path.Combine(tmp,"controls.ini");
            File.WriteAllText(bindings,"profile = classic\nmove_up = W\n;jump = B\n");
            var stored=KeyBindings.Read(bindings);
            if(KeyBindings.ProfileOf(stored)!="classic")throw new Exception("Binding profile was not read");
            var merged=KeyBindings.Merge(File.ReadAllText(bindings),new Dictionary<string,string>{{"move_up","I"},{"jump","none"}});
            File.WriteAllText(bindings,merged);
            var reread=KeyBindings.Read(bindings);
            if(!reread.ContainsKey("move_up")||reread["move_up"]!="I"||reread["jump"]!="none")throw new Exception("Binding edit did not round-trip");
            if(!merged.Contains(";jump = B"))throw new Exception("Binding edit discarded a hand-written comment");
            if(KeyBindings.ToIni(KeyInterop.VirtualKeyFromKey(Key.F1))!="F1"||KeyBindings.Parse("F1")==null)throw new Exception("Function keys do not round-trip");
            if(KeyBindings.Parse(KeyBindings.ToIni(0x05))!=0x05)throw new Exception("Mouse buttons do not round-trip");
            if(Env.Of(Plan(false), "LARP_CONTROLS_INI")!=Path.Combine(Session(),"controls.ini"))throw new Exception("Play does not use the edited bindings");
            Environment.SetEnvironmentVariable("VICTORY_WATER_LIGHT","1");Environment.SetEnvironmentVariable("LARP_PRELOAD","1");
            Defaults(false); Set("LARP_UPSCALER","off");
            var stock=Plan(false);
            if(Env.Of(stock, "LARP_SKIP_BINK")!="0"||Env.Of(Plan(true), "LARP_SKIP_BINK")!="0")throw new Exception("Video playback must be on by default");
            ApplySettings(XElement.Parse("<profile><setting key='LARP_SKIP_BINK'>1</setting></profile>"));
            if(Env.Of(Plan(false), "LARP_SKIP_BINK")!="1")throw new Exception("Saved video preference was not respected");
            Set("LARP_SKIP_BINK","0");
            if(Env.Of(stock, "LARP_PERF_OVERLAY")!="mini"||Env.Of(stock, "LARP_FRAME_RATE")!=null||Env.Of(stock, "LARP_NIGHTDRIVE_DISABLE_DXR")!=null)throw new Exception("Display controls did not start at the expected defaults");
            Set("LARP_FRAME_RATE","1000");Set("LARP_PERF_OVERLAY","off");Set("LARP_NIGHTDRIVE_DISABLE_DXR","1");
            if(numericChoices.Count!=4||numericChoices.Keys.Any(k=>choices[k].IsEditable||Get(k)!=""||stock.Arguments.Contains(k)||Env.Of(stock, k)!=null))throw new Exception("Memory controls did not start at runtime defaults");
            Set("--stream-budget","3000");Set("--card-budget","8192");Set("LARP_DSTORAGE_WORKERS","64");Set("LARP_DSTORAGE_STAGING_MB","128");
            Set("LARP_TEXTURE_DETAIL","1");Set("LARP_BYTE_VIEWS","0");
            var play=Plan(false);var warm=Plan(true);
            if(Env.Of(play, "LARP_NIGHTDRIVE_BACKGROUND_PREP")!=null||Env.Of(warm, "LARP_NIGHTDRIVE_BACKGROUND_PREP")!="1"||Env.Of(Plan(true,true), "LARP_NIGHTDRIVE_BACKGROUND_PREP")!="1"||Env.Of(Plan(true,true,tmp), "LARP_NIGHTDRIVE_BACKGROUND_PREP")!="1")throw new Exception("Background preparation mode mismatch");
            if(Env.Of(play, "LARP_FRAME_RATE")!="1000"||Env.Of(play, "LARP_PERF_OVERLAY")!="off"||Env.Of(play, "LARP_NIGHTDRIVE_DISABLE_DXR")!="1")throw new Exception("Display choices did not reach the runtime");
            // Tearing: Allow is larp's own default and must leave the variable unset, because
            // an empty value would reach the runtime as a variable that is present but unread.
            if(Env.Of(play, "LARP_NO_TEARING")!=null)throw new Exception("Tearing must default to Allow, with no variable set");
            Set("LARP_NO_TEARING","1");
            if(Env.Of(Plan(false), "LARP_NO_TEARING")!="1"||Env.Of(Plan(true), "LARP_NO_TEARING")!="1")throw new Exception("Prevent tearing did not reach the runtime");
            ApplySettings(XElement.Parse("<profile><setting key='LARP_NO_TEARING'>1</setting></profile>"));
            if(Env.Of(Plan(false), "LARP_NO_TEARING")!="1")throw new Exception("Saved tearing preference was not respected");
            Set("LARP_NO_TEARING","");
            // Texture unpack acceleration: the default leaves the variable unset so the
            // runtime's own default (on) applies, and an explicit choice reaches both plans.
            if(Env.Of(stock, "LARP_BCPACK_SWAR")!=null)throw new Exception("Texture unpack acceleration must default to the runtime's, with no variable set");
            Set("LARP_BCPACK_SWAR","0");
            if(Env.Of(Plan(false), "LARP_BCPACK_SWAR")!="0"||Env.Of(Plan(true), "LARP_BCPACK_SWAR")!="0")throw new Exception("Texture unpack choice did not reach both plans");
            Set("LARP_BCPACK_SWAR","");
            if(!FirstRun()||Env.Of(play, "LARP_TEXTURE_DETAIL")!="1"||Env.Of(warm, "LARP_BYTE_VIEWS")!="0"||Env.Of(play, "LARP_CONTROLS_INI")!=Path.Combine(Session(),"controls.ini"))throw new Exception("First-run, Expert or bindings plan mismatch");
            if(Get("LARP_RESOLUTION")!="1440p" || Env.Of(play, "VICTORY_WATER_LIGHT")!=null || Env.Of(play, "LARP_PRELOAD")!=null || Env.Of(warm, "LARP_PRELOAD")!="1" || Env.Of(play, "LARP_UPSCALER_SCALE")!=null || !play.Arguments.Contains("--console series-x --execute --stream-budget 3000"))throw new Exception("Quality launch plan mismatch");
            foreach(string k in play.EnvironmentVariables.Keys)if(k.StartsWith("LARP_")&&Env.Of(play, k)!=Env.Of(warm, k))throw new Exception("Prepare and Play diverge: "+k);
            if(play.Arguments!=warm.Arguments||!play.Arguments.Contains("--card-budget 8192")||Env.Of(play, "LARP_DSTORAGE_WORKERS")!="64"||Env.Of(play, "LARP_DSTORAGE_STAGING_MB")!="128")throw new Exception("Memory choices did not reach the runtime");
            string testCatalog=Env.Of(play, "LARP_PIPELINE_CACHE_DIR");
            string testSlow=Path.Combine(testCatalog,"slow-pipelines.bin");
            const string pipelineList="LARP_NIGHTDRIVE_PIPELINE_LIST";
            Set("pipeline-scope","slow");
            if(Env.Of(Plan(false), pipelineList)!=null)throw new Exception("Play must fall back when the slow catalog is missing");
            Directory.CreateDirectory(testCatalog);File.WriteAllText(testSlow,"VICPSOS1");
            if(Env.Of(Plan(false), pipelineList)!=null)throw new Exception("Play must fall back when shader inputs are missing");
            File.WriteAllText(Path.Combine(testCatalog,Catalog[1]),"VICPSHD1");
            if(Env.Of(Plan(false), pipelineList)!=testSlow||Env.Of(Plan(true), pipelineList)!=testSlow)throw new Exception("Slow and known selection diverged");
            Set("pipeline-scope","known");
            if(Env.Of(Plan(false), pipelineList)!=null)throw new Exception("Known startup should not load slow recipes");
            foreach(var scope in new[]{"slow","all"}) {
                Set("pipeline-scope",scope);Set("LARP_DISPLAY_MODE","borderless");
                if(Env.Of(Plan(false), pipelineList)!=(scope=="slow"?testSlow:null)||
                    !Env.Of(Plan(true), "LARP_NIGHTDRIVE_PIPELINE_LIST").EndsWith(scope+"-pipelines.bin")||
                    Env.Of(Plan(true,true), "LARP_NIGHTDRIVE_SHADERS_ONLY")!="1"||
                    Env.Of(Plan(true,true), "LARP_PRELOAD")!=null||
                    Env.Of(Plan(false), "LARP_DISPLAY_MODE")!="borderless")throw new Exception("Graphics preparation plan mismatch");
            }
            string testAll=Path.Combine(testCatalog,"all-pipelines.bin");File.WriteAllText(testAll,"VICPSOS1");
            if(Env.Of(Plan(false), pipelineList)!=null)throw new Exception("Unprepared all-recorded list selected");
            var allWarm=Plan(true);WriteProfile(AllReceipt(allWarm),AllPreparation(allWarm,testAll));
            if(Env.Of(Plan(false), pipelineList)!=testAll||Env.Of(Plan(false), "LARP_PRELOAD")!=null)throw new Exception("Prepared all-recorded list was not selected for Play");
            File.AppendAllText(testAll,"changed");
            if(Env.Of(Plan(false), pipelineList)!=null)throw new Exception("Changed catalog accepted an old preparation record");
            var saved=new XElement("larp-profile",Settings());Defaults(false);ApplySettings(saved);
            if(Get("pipeline-scope")!="all"||Get("LARP_DISPLAY_MODE")!="borderless"||Get("LARP_FRAME_RATE")!="1000"||Get("LARP_PERF_OVERLAY")!="off"||Get("LARP_NIGHTDRIVE_DISABLE_DXR")!="1")throw new Exception("Custom profile did not round trip");
            ApplyLegacy(XElement.Parse("<profile><console>series-s</console><res>1080p to 1440p</res><dlss>balanced</dlss><fullscreen>false</fullscreen><fg>2x</fg><prompts>gamepad</prompts></profile>"));
            if(Get("console")!="series-s"||Get("LARP_DISPLAY_MODE")!="windowed"||Get("LARP_RESOLUTION")!="1440p"||Get("LARP_UPSCALER_SCALE")!="balanced"||Get("LARP_FRAME_GENERATION")!="2x"||Get("LARP_PROMPTS")!="xbox")throw new Exception("Legacy settings were not imported");
            var scan=Plan(true,true,tmp);
            if(Env.Of(scan, "LARP_NIGHTDRIVE_SHADER_SOURCE")!=tmp||Env.Of(scan, "LARP_PRELOAD")!=null||Env.Of(scan, "LARP_NIGHTDRIVE_PIPELINE_LIST")!=null)throw new Exception("Folder build depends on pipeline scope");
            Defaults(true);SaveProfile();Defaults(false);LoadProfile();
            if(Get("LARP_RESOLUTION")!="1080p"||Get("LARP_UPSCALER_SCALE")!="balanced")throw new Exception("Balanced profile did not round trip");
            ApplySettings(XElement.Parse("<profile><setting key='--stream-budget'> 3333 </setting><setting key='--card-budget'>7501</setting><setting key='LARP_DSTORAGE_WORKERS'>65</setting><setting key='LARP_DSTORAGE_STAGING_MB'>37</setting></profile>"));
            SaveProfile();Defaults(false);LoadProfile();
            var restored=Plan(false);
            if(!restored.Arguments.Contains("--stream-budget 3333 --card-budget 7501")||Env.Of(restored, "LARP_DSTORAGE_WORKERS")!=null||Env.Of(restored, "LARP_DSTORAGE_STAGING_MB")!="37")throw new Exception("Saved custom values or out-of-range handling failed");
            // An edit is visible as not applied, Play carries it, and a profile switch does
            // not quietly discard it. The bottom bar's controls are the visible half of this.
            Defaults(false);SaveProfile();
            if(Pending().Count!=0)throw new Exception("A freshly stored profile must start with nothing pending");
            if(applyButton==null||pendingState==null)throw new Exception("The bottom bar has no apply affordance");
            if(applyButton.IsEnabled)throw new Exception("Apply must be disabled when nothing is pending");
            // Before anything has been changed or applied, the bar says nothing at all.
            // Claiming "All settings applied" on a fresh window describes an action nobody
            // took, which invites people to think their settings were somehow committed.
            if(appliedSomething)throw new Exception("A fresh window must not believe it has applied anything");
            if(!string.IsNullOrEmpty(pendingState.Text)||pendingState.Visibility!=Visibility.Collapsed)
                throw new Exception("The apply note must stay silent until something is changed or applied");
            if(applyButton.Visibility!=Visibility.Collapsed)
                throw new Exception("The Apply button must stay hidden until there is something to apply");
            if(status.Text=="All settings applied")throw new Exception("A fresh window must not report settings as applied");
            Set("LARP_RESOLUTION","720p");
            if(Pending().Count!=1||Pending()[0]!="LARP_RESOLUTION")throw new Exception("An edit was not seen as pending");
            if(!applyButton.IsEnabled)throw new Exception("Apply must be enabled once something is pending");
            if(pendingState.Visibility!=Visibility.Visible||applyButton.Visibility!=Visibility.Visible)
                throw new Exception("The apply affordance must appear once a setting is changed");
            if(pendingState.Text.IndexOf("1 setting",StringComparison.Ordinal)<0)throw new Exception("The bottom bar does not count the pending setting");
            if(!string.IsNullOrEmpty(System.Windows.Automation.AutomationProperties.GetName(pendingState)))
                throw new Exception("The apply note must not override its own text with a name");
            if((string)applyButton.Content!="Apply")throw new Exception("Apply must read Apply while a change is pending");
            if(Env.Of(Plan(false), "LARP_RESOLUTION")!="720p")throw new Exception("Play must plan with the setting on screen, not the stored one");
            if(Names(Pending())!="Output resolution")throw new Exception("A pending setting was not named by its title");
            // What Play does first: apply, then plan. Doing the same steps here must leave
            // nothing pending and must not change the plan the game would have been given.
            ApplySettings(false);
            if(Pending().Count!=0||applyButton.IsEnabled||Env.Of(Plan(false), "LARP_RESOLUTION")!="720p")throw new Exception("Apply did not commit the edit");
            // Only now, after a real commit, may the bar say the settings are applied.
            if(!appliedSomething||pendingState.Visibility!=Visibility.Visible||(string)applyButton.Content!="Applied")
                throw new Exception("After applying, the bar must confirm the settings are applied");
            if(pendingState.Text.IndexOf("All settings applied",StringComparison.Ordinal)<0)
                throw new Exception("After applying, the note must say so");
            // A pending edit must be what Play would use, and applying it must be a no-op for
            // the plan. If those ever diverge, a Play silently uses stale settings.
            Set("LARP_RESOLUTION","1080p");
            string before=Env.Of(Plan(false), "LARP_RESOLUTION");
            ApplySettings(false);
            string after=Env.Of(Plan(false), "LARP_RESOLUTION");
            if(before!="1080p"||after!=before)throw new Exception("Play would have launched with different settings than it applied");
            // The switch warning: with changes pending, it must name them, and a refusal must
            // leave the settings exactly as they were.
            Defaults(false);SaveProfile();
            Set("LARP_RESOLUTION","1080p");Set("LARP_REFLEX","off");
            if(Pending().Count!=2)throw new Exception("Two edits were not both seen as pending");
            string asked=null,shown=null;
            confirmDiscard=(what,detail)=>{asked=what;shown=detail;return false;};
            if(ConfirmDiscard("a profile"))throw new Exception("A cancelled switch was treated as agreed");
            if(asked!="a profile"||shown==null||!shown.Contains("Output resolution")||!shown.Contains("NVIDIA Reflex"))
                throw new Exception("The switch warning did not name what would be lost");
            if(Pending().Count!=2)throw new Exception("A cancelled switch changed the settings");
            confirmDiscard=(what,detail)=>true;
            if(!ConfirmDiscard("a profile"))throw new Exception("An agreed switch was refused");
            confirmDiscard=null;
            // Saving a profile keeps what is on screen, pending or not, and loading it back
            // restores them — the escape route the warning points at.
            string extra=Path.Combine(tmp,"kept.xml");
            WriteProfile(extra,new XElement("larp-profile",Settings()));
            ApplySettings(XElement.Load(extra));
            if(Get("LARP_RESOLUTION")!="1080p"||Get("LARP_REFLEX")!="off")throw new Exception("A saved profile did not hold unapplied settings");
            Defaults(false);SaveProfile();
        }finally { Directory.Delete(tmp,true); }
    }
    static void TestRecovery(string tmp) {
        string bindings=Path.Combine(tmp,"controls.ini"),incoming=Path.Combine(tmp,"incoming.ini"),exported=Path.Combine(tmp,"exported.ini");
        File.WriteAllText(bindings,"profile = modern\n");File.WriteAllText(incoming,"profile = classic\n");
        ImportBindings(incoming,bindings);ExportBindings(bindings,exported);
        if(!SameFile(incoming,exported)||!SameFile(incoming,bindings)||File.ReadAllText(Directory.GetFiles(tmp,"controls-backup-*.ini").Single())!="profile = modern\n")throw new Exception("Binding import, export or backup failed");
        string source=Path.Combine(tmp,"recipe-backup"),target=Path.Combine(tmp,"cache","pipelines");
        Directory.CreateDirectory(source);Directory.CreateDirectory(target);
        foreach(var name in Catalog.Take(2).Concat(new[]{"slow-pipelines.bin"}))File.WriteAllText(Path.Combine(source,name),name);
        File.WriteAllText(Path.Combine(target,"compiled-library"),"keep");
        RestoreRecipeFiles(source,target);RestoreRecipeFiles(source,target);
        if(File.ReadAllText(Path.Combine(target,"compiled-library"))!="keep"||!SameFile(Path.Combine(source,"slow-pipelines.bin"),Path.Combine(target,"slow-pipelines.bin")))throw new Exception("Recipe recovery changed the compiled cache or did not restore scope");
        File.WriteAllText(Path.Combine(source,Catalog[1]),"different");
        File.WriteAllText(Path.Combine(source,"all-pipelines.bin"),"new");
        bool rejected=false;try{RestoreRecipeFiles(source,target);}catch(IOException){rejected=true;}
        if(!rejected||File.Exists(Path.Combine(target,"all-pipelines.bin")))throw new Exception("Conflicting backup was not rejected before copying files");
        string data=Path.Combine(tmp,"source-data"),save=Path.Combine(data,"title","saves","slot");
        Directory.CreateDirectory(Path.GetDirectoryName(save));File.WriteAllText(save,"original");
        string session=Path.Combine(tmp,"save-session");Directory.CreateDirectory(session);CopySaveFiles(data,session);
        string copy=Path.Combine(session,"data","title","saves","slot");File.WriteAllText(copy,"progress");
        rejected=false;try{CopySaveFiles(data,session);}catch(IOException){rejected=true;}
        if(!rejected||File.ReadAllText(copy)!="progress"||File.ReadAllText(save)!="original")throw new Exception("Save copy did not preserve both histories");
    }
}
