using System;
using System.Collections.Concurrent;
using System.Collections.Generic;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Reflection;
using System.Threading;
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

internal sealed partial class LarpLauncher {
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
    internal const int ModsTab = 5;
    internal const int TabCount = 9;
    ModsPage modsPage;
    TabControl playOptionTabs;
    Grid playLayout;
    StackPanel playBottom;
    // Read once when the window is built, then refreshed when the person asks to apply it.
    readonly NvidiaShaderHeap shaderHeap = new NvidiaShaderHeap();
    // The Controls page. Rebuilt when the person opens the tab so a profile or
    // binding imported elsewhere is picked up without restarting the launcher.
    ControlsPage controlsPage;
    // The Settings card, so the self-test can prove where it sits and that it can read the driver.
    FrameworkElement heapCard;
    const int CustomPreset=3;
    static readonly string[] PresetNames={"Quality (default)","Balanced","Lower memory — Series S","Custom"};
    readonly ComboBox preset = new ComboBox { ItemsSource=PresetNames, SelectedIndex=0 };
    TextBlock activePresetLabel;
    // The settings as last applied, which is exactly what Play will use. Anything that
    // differs from this is a change the person has made but not kept: the bottom bar says
    // so, Apply commits it, and Play applies before launching so a change is never lost.
    Dictionary<string,string> applied;
    // The cache folder is picked with a browser rather than a list, so it is tracked beside
    // the choices instead of inside them: same applied/pending accounting, different control.
    const string CacheKey="cache-folder";
    const string PlayPipelineQueue="play-pipeline-queue";
    const string ListOnlySwitch="LARP_PREWARM_LIST_ONLY";
    const string EarlyPlaySwitch="LARP_NIGHTDRIVE_EARLY_PLAY_QUEUE";
    const string AsyncResidencySwitch="LARP_NIGHTDRIVE_ASYNC_TEXTURE_RESIDENCY";
    const string MipAheadBudgetSwitch="LARP_NIGHTDRIVE_MIPS_AHEAD_MIB";
    const string NativeModsSwitch="LARP_NO_MODS";
    const string ViseChoice="nightdrive-vise";
    string cacheFolder="",appliedCacheFolder="";
    TextBox cacheShown;
    TextBlock cacheUsage;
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
        if(args.Length==3 && args[0]=="--test-audio-delivery") {
            using(var log=new StreamWriter(args[2])) {
                try {
                    string folder=AudioDeliveryCapture.NativeTest(args[1],line=>{lock(log){log.WriteLine(line);log.Flush();}});
                    log.WriteLine("Audio trace ownership, silent Windows output and XML export passed. "+folder);return 0;
                }catch(Exception ex){log.WriteLine(ex);return 1;}
            }
        }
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
        if(args.Length==4 && args[0]=="--install-vise") {
            using(var log=new StreamWriter(args[3])) {
                try {
                    AppRoot=Path.GetFullPath(args[2]);
                    var launcher=new LarpLauncher();
                    string runtime=LarpRuntimeStore.Resolve(AppRoot),home=LarpMods.Vise.Home(AppRoot);
                    Action<string> progress=line=>{log.WriteLine(line);log.Flush();};
                    LarpMods.Vise.InstallVise(args[1],home,runtime,progress);
                    LarpMods.Vise.SynchronizeRuntime(home,runtime,progress);
                    log.WriteLine("VISE is installed for this launcher runtime.");return 0;
                } catch(Exception error) {log.WriteLine(error);return 1;}
            }
        }
        if(args.Length==2 && args[0]=="--self-test") {
            string isolated=Path.Combine(Path.GetTempPath(),"nd-launcher-self-test-"+Guid.NewGuid().ToString("N"));
            using(var log=new StreamWriter(args[1])) {
                try { AppRoot=isolated;new LarpLauncher().SelfTest();log.WriteLine("larp launcher settings and runtime plan passed");return 0; }
                catch(Exception e) {log.WriteLine(e);return 1;}
                finally {if(Directory.Exists(isolated))Directory.Delete(isolated,true);}
            }
        }
        if(args.Length==5 && args[0]=="--test-recipe-roundtrip") {
            using var log=new StreamWriter(args[4]);
            try {TestRecipeRoundTrip(args[1],args[2],args[3],log);return 0;}
            catch(Exception error) {log.WriteLine(error);return 1;}
        }
        if(args.Length==5 && (args[0]=="--export-plan"||args[0]=="--export-current-plan")) {
            try {
                AppRoot=Path.GetFullPath(args[2]);var launcher=new LarpLauncher();
                launcher.game.Text=Path.GetFullPath(args[3]);
                if(args[0]=="--export-plan")launcher.Set("LARP_UPSCALER","dlss");
                bool folder=args[1]=="shader-folder";
                var p=launcher.Plan(args[1]!="play",args[1]=="shaders"||folder,folder?launcher.game.Text:null);
                TitleSettingsFile.Apply(TitleSettingsFile.PathFor(launcher.game.Text.Trim(),p.WorkingDirectory),launcher.Snapshot());
                new XElement("plan",new XAttribute("exe",p.FileName),new XAttribute("args",p.Arguments),new XAttribute("cwd",p.WorkingDirectory),p.EnvironmentVariables.Keys.Cast<string>().Where(k=>k.StartsWith("LARP_")||k.StartsWith("VISE_")||k=="NIGHTDRIVE_TITLE_SETTINGS").Select(k=>new XElement("env",new XAttribute("key",k),Env.Of(p, k)))).Save(args[4]);
                return 0;
            }catch(Exception e){File.WriteAllText(args[4],e.ToString());return 1;}
        }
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
        playOptionTabs=new TabControl {Style=(Style)view.Resources["PlayTabs"],Margin=new Thickness(0,8,0,0)};
        Find<Expander>("PlayTuning").Content=playOptionTabs;
        form=PlayTab("Profiles")[0];
        Row("Quick presets",preset);
        activePresetLabel=new TextBlock {Style=(Style)view.Resources["Hint"]};form.Children.Add(activePresetLabel);
        var presets=new WrapPanel();var usePreset=Button(presets,"Use this preset",ApplyPreset);
        preset.SelectionChanged+=(s,e)=>usePreset.IsEnabled=preset.SelectedIndex>=0&&preset.SelectedIndex<CustomPreset;
        Button(presets,"Save profile…",()=>TransferProfile(false)); Button(presets,"Load profile…",()=>TransferProfile(true));form.Children.Add(presets);
        var display=PlayTab("Display",true);form=display[0];
        Choice("LARP_RESOLUTION","Output resolution","Game default|","4K|4k","1440p|1440p","1080p|1080p","936p|936p","720p|720p");
        Choice("LARP_DISPLAY_MODE","Window mode","Windowed|windowed","Borderless fullscreen|borderless");form=display[1];
        Choice("LARP_NO_TEARING","Screen tearing","Allow (lowest latency)|","Prevent (composited)|1");
        form.Children.Add(new TextBlock {Style=(Style)view.Resources["Hint"],Text="Preventing tearing asks Windows to compose each frame before it reaches the screen. That costs about one frame of latency, so leave it on Allow unless you can see tearing."});
        var rendering=PlayTab("Rendering",true);form=rendering[0];
        Choice("LARP_UPSCALER","Upscaler","DittoSR|dittosr","Automatic|","DLSS|dlss","FSR|fsr","Game upscaler|off");
        Choice("LARP_UPSCALER_SCALE","Render scale","Quality|quality","Balanced|balanced","Performance|performance","Ultra performance|ultra performance","Ultra quality|ultra quality","Native|native");form=rendering[1];
        Choice("console","Console model","Series X|series-x","Series S|series-s");
        Choice("LARP_NIGHTDRIVE_DISABLE_DXR","Hardware ray tracing","On (recommended)|","Off (for troubleshooting)|1");
        choices["LARP_NIGHTDRIVE_DISABLE_DXR"].ToolTip="Turning ray tracing off can leave lighting and reflections missing. Some scenes may not load correctly without it.";
        var frames=PlayTab("Frame rate",true);form=frames[0];
        Choice("LARP_FRAME_RATE","Frame rate target","Game default|","30 FPS|30","40 FPS|40","60 FPS|60","120 FPS|120","Effectively uncapped (1,000 FPS target)|1000");
        Choice("LARP_PERF_OVERLAY","FPS display","Compact|mini","Detailed|medium","Off|off");form=frames[1];
        Choice("LARP_FRAME_GENERATION","Frame generation","Off|off","2×|2x","3×|3x","4×|4x","5×|5x","6×|6x");
        Choice("LARP_FRAME_GENERATOR","Frame generator","Automatic|","DLSS|dlss","FSR|fsr","MVFG|mvfg","DittoSR|ditto");
        choices["LARP_FRAME_GENERATION"].ToolTip="Adds displayed frames without increasing simulation speed. Configure it under Performance → Frame generation.";
        var saveCard=Card(Find<StackPanel>("Page0"));
        form=new StackPanel {Margin=new Thickness(0,8,0,0)};
        saveCard.Children.Add(new Expander {Header="Saves",Content=form});
        form.Children.Add(new TextBlock{Style=(Style)view.Resources["Hint"],Text="Back up your progress to a file or restore it here. Restoring keeps a backup of the saves it replaces. Settings and graphics caches aren’t included."});
        var save=new WrapPanel();Button(save,"Back up saves…",()=>TransferSaves(false));Button(save,"Restore saves…",()=>TransferSaves(true));form.Children.Add(save);
        var history=new WrapPanel();Button(history,"Choose save history…",ImportSaveHistory);Button(history,"Copy existing save…",ImportSave);form.Children.Add(history);
        // Keep the two optional tool cards alongside each other when collapsed;
        // expanded tools retain the full page width, and narrow windows stack them.
        var playPage=Find<StackPanel>("Page0");var tuningCard=(Border)Find<Expander>("PlayTuning").Parent;var savesBorder=(Border)saveCard.Parent;
        playPage.Children.Remove(tuningCard);playPage.Children.Remove(savesBorder);
        var tools=new Grid();tools.ColumnDefinitions.Add(new ColumnDefinition());tools.ColumnDefinitions.Add(new ColumnDefinition());
        tools.RowDefinitions.Add(new RowDefinition {Height=GridLength.Auto});tools.RowDefinitions.Add(new RowDefinition {Height=GridLength.Auto});
        tools.Children.Add(tuningCard);tools.Children.Add(savesBorder);playPage.Children.Add(tools);
        var saves=(Expander)saveCard.Children[0];var tuning=Find<Expander>("PlayTuning");
        Action arrangeTools=()=> {
            if(!tools.Children.Contains(tuningCard)) {Grid.SetColumn(savesBorder,0);Grid.SetRow(savesBorder,0);Grid.SetColumnSpan(savesBorder,2);savesBorder.Margin=new Thickness(0,0,0,12);return;}
            bool beside=tools.ActualWidth>=620&&!saves.IsExpanded&&!tuning.IsExpanded;
            Grid.SetColumn(savesBorder,beside?1:0);Grid.SetRow(savesBorder,beside?0:1);
            Grid.SetColumnSpan(tuningCard,beside?1:2);Grid.SetColumnSpan(savesBorder,beside?1:2);
            tuningCard.Margin=new Thickness(0,0,beside?6:0,12);savesBorder.Margin=new Thickness(beside?6:0,0,0,12);
        };
        tools.SizeChanged+=(s,e)=>arrangeTools();saves.Expanded+=(s,e)=>arrangeTools();saves.Collapsed+=(s,e)=>arrangeTools();tuning.Expanded+=(s,e)=>arrangeTools();tuning.Collapsed+=(s,e)=>arrangeTools();arrangeTools();
        // A star-sized hero takes the remaining viewport; the lower controls stay
        // at its bottom. Minimum content height still allows small windows to scroll.
        var hero=(Border)playPage.Children[0];playPage.Children.Remove(hero);
        playBottom=new StackPanel();
        foreach(UIElement child in playPage.Children.Cast<UIElement>().ToArray()) {playPage.Children.Remove(child);playBottom.Children.Add(child);}
        playLayout=new Grid();playLayout.RowDefinitions.Add(new RowDefinition {Height=new GridLength(1,GridUnitType.Star)});
        playLayout.RowDefinitions.Add(new RowDefinition {Height=GridLength.Auto});
        playLayout.Children.Add(hero);Grid.SetRow(playBottom,1);playLayout.Children.Add(playBottom);playPage.Children.Add(playLayout);
        Find<ScrollViewer>("Viewport").SizeChanged+=(s,e)=>SizePlayLayout();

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
        NumericChoice("--stream-budget","Game streaming budget","Automatic",1,1048576," MB",MemoryBudgets);
        NumericChoice("--card-budget","GPU memory budget","Automatic",1,1048576," MB",MemoryBudgets);
        NumericChoice("LARP_DSTORAGE_WORKERS","Decompression threads","Automatic",1,64,"",Enumerable.Range(1,64));
        NumericChoice("LARP_DSTORAGE_STAGING_MB","Storage staging buffer","Automatic",16,512," MB",new[]{16,24,32,48,64,96,128,192,256,384,512});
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
            Defaults(false);
            SaveProfile();appliedSomething=true;MarkApplied();
            ReportChange("Quality settings restored",before);
        });form.Children.Add(saveSettings);
        AddExpertSettings(settings);
        AddModSettings(Find<StackPanel>("Page"+ModsTab));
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
        Choice(PlayPipelineQueue,"New pipelines during Play","Queue when created (default)|early","Compile when first needed|on-demand");
        form.Children.Add(new TextBlock{Style=(Style)view.Resources["Hint"],Text="Queue when created gives the compiler a head start after the initial world load. It may do more work while you play, but does not change startup or Prepare pipelines."});
        var actions=new WrapPanel();Button(actions,"Prepare pipelines",()=>Start(true));Button(actions,"Build shaders only",()=>Start(true,true));Button(actions,"Check queue size",InspectQueue);form.Children.Add(actions);
        Button(actions,"Export recipes…",()=>TransferRecipePack(false));
        Button(actions,"Import recipes…",()=>TransferRecipePack(true));
        form.Children.Add(new TextBlock{Style=(Style)view.Resources["Hint"],Text="Play loads the selected list when available. All recorded requires successful pipeline preparation first."});
        form=Card(prep);Heading("Cache folder");
        form.Children.Add(new TextBlock{Style=(Style)view.Resources["Hint"],Text="Decoded textures and graphics caches can fill a drive. Choose another folder to keep them there; the folder is remembered per title, and moving an existing cache keeps what was already prepared."});
        CacheFolderRow(form);
        Click("BrowseGame",BrowseGame);Click("NextStep",()=>{if(!GameLocation.Valid(game.Text.Trim()))BrowseGame();else if(FirstRun())Navigate(1);else Start(false);});
        Click("Launch",()=>Start(false));Click("HeroSecondary",()=>Navigate(1));
        Click("HeroMods",()=>Navigate(ModsTab));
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
        ReworkSettingsLayout();
        Find<StackPanel>("Page4").Children.Insert(1,preparationActivity.View);
        Find<StackPanel>("Page1").Children.Insert(2,preparationPage.View);
        for(int i=0;i<TabCount;i++){int index=i;Click("Nav"+i,()=>Navigate(index));}
        Defaults(false); LoadProfile();
        game.TextChanged+=(s,e)=>RefreshGame();Navigate(0);RefreshGame();
        view.Closing+=(s,e)=>{if(busy) {e.Cancel=true;status.Text="Close the title before closing the launcher.";} else {try {SaveProfile();}catch(Exception error){e.Cancel=true;status.Text=error.Message;}}};
    }
    // A preset replaces every setting on every page, so it is the biggest overwrite the
    // launcher offers. Warn first, then say exactly what it changed rather than only that
    // something happened.
    int appliedPreset;
    void ApplyPreset() {
        int selected=preset.SelectedIndex;
        if(selected<0||selected>=CustomPreset)return;
        string name=PresetNames[selected];
        if(!ConfirmDiscard("\""+name+"\"")) {preset.SelectedIndex=appliedPreset;return;}
        var before=Snapshot();
        Defaults(selected==1, lowerMemory:selected==2);
        SaveProfile();
        appliedSomething=true;
        ReportChange("\""+name+"\" applied",before);
    }
    Dictionary<string,string> Snapshot() {return choices.Keys.ToDictionary(k=>k,Get);}
    Dictionary<string,string> ProfileSnapshot() {
        var values=Snapshot();values[CacheKey]=cacheFolder;return values;
    }
    void ReportChange(string what,Dictionary<string,string> before) {
        var changed=choices.Keys.Where(k=>before.TryGetValue(k,out var was)&&was!=Get(k)).ToList();
        if(before.TryGetValue(CacheKey,out var cache)&&!String.Equals(cache,cacheFolder,StringComparison.OrdinalIgnoreCase))changed.Add(CacheKey);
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
                var before=ProfileSnapshot();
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
            case "Title default": case "Game default": Set("LARP_RESOLUTION","");break;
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
    void SetWorkPagesEnabled(bool enabled) {
        foreach(int page in new[]{0,1,2,ModsTab,GraphicsTab,AudioTab,PerformanceTab})Find<StackPanel>("Page"+page).IsEnabled=enabled;
    }
    void Navigate(int page) {
        // Reject an out-of-range page instead of silently selecting nothing. A stray
        // index used to look like a working tab switch that happened to show no page.
        if(page<0||page>=TabCount)throw new ArgumentOutOfRangeException(nameof(page),page,"No such tab in the shell");
        // Leaving Controls while a key is being captured would otherwise leave the
        // row showing "Press a key…" for a binding that is no longer being edited.
        if(page!=ControlsTab&&controlsPage!=null)controlsPage.CancelCapture();
        if(page==ControlsTab&&controlsPage!=null)Guard(controlsPage.Reload);
        if(page==ModsTab&&modsPage!=null)modsPage.Refresh();
        if(page==GraphicsTab||page==AudioTab||page==PerformanceTab)RefreshInheritedSettings();
        for(int i=0;i<TabCount;i++) {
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
    void SizePlayLayout() {if(playLayout!=null)playLayout.MinHeight=Math.Max(0,Find<ScrollViewer>("Viewport").ActualHeight-26);}
    StackPanel[] PlayTab(string label,bool pair=false) {
        var left=new StackPanel();var right=new StackPanel();
        var grid=new Grid {Margin=new Thickness(0,8,0,0)};
        grid.ColumnDefinitions.Add(new ColumnDefinition());grid.Children.Add(left);
        if(pair) {grid.ColumnDefinitions.Add(new ColumnDefinition {Width=new GridLength(16)});grid.ColumnDefinitions.Add(new ColumnDefinition());Grid.SetColumn(right,2);grid.Children.Add(right);}
        var tab=new TabItem {Header=label,Content=grid};
        System.Windows.Automation.AutomationProperties.SetName(tab,label+" Play options");playOptionTabs.Items.Add(tab);
        return new[]{left,right};
    }
    void TestPlayLayout() {
        Navigate(0);
        var journey=Find<Border>("SetupJourney");var tuning=Find<Expander>("PlayTuning");
        var root=(FrameworkElement)view.Content;var viewport=Find<ScrollViewer>("Viewport");
        var oldJourney=journey.Visibility;bool oldTuning=tuning.IsExpanded;int oldTab=playOptionTabs.SelectedIndex;
        Action<Size> layout=size=> {root.Measure(size);root.Arrange(new Rect(size));root.UpdateLayout();SizePlayLayout();root.Measure(size);root.Arrange(new Rect(size));root.UpdateLayout();};
        var before=Snapshot();
        try {
            tuning.IsExpanded=false;
            if(Find<Viewbox>("HeroArtwork").Stretch!=Stretch.Uniform)throw new Exception("Hero artwork must fit without cropping or distortion.");
            double shortHero=0;
            foreach(bool first in new[]{false,true}) {
                journey.Visibility=first?Visibility.Visible:Visibility.Collapsed;
                foreach(var size in new[]{new Size(1000,740),new Size(1100,800),new Size(1920,1080),new Size(2560,1380)}) {
                    layout(size);
                    TestHeroArtwork();
                    if(viewport.ScrollableHeight>1)throw new Exception("Play page overflows at "+size+" (first run="+first+", overflow="+viewport.ScrollableHeight+").");
                    double bottom=playBottom.TranslatePoint(new Point(0,playBottom.ActualHeight),viewport).Y;
                    if(Math.Abs(bottom-(viewport.ActualHeight-6))>2)throw new Exception("Play tools are not anchored to the viewport bottom: "+bottom+" / "+viewport.ActualHeight);
                    if(!first&&size.Height==740)shortHero=Find<Grid>("HeroScene").ActualHeight;
                    if(!first&&size.Height==1380&&Find<Grid>("HeroScene").ActualHeight<=shortHero+400)throw new Exception("Play banner does not fill the available height.");
                }
            }
            if(((Border)tuning.Parent).IsDescendantOf(Find<StackPanel>("Page0")))throw new Exception("Play options expander remains on Play.");
            if(Snapshot().Any(x=>before[x.Key]!=x.Value))throw new Exception("Resizing Play changed saved settings.");
            tuning.IsExpanded=false;journey.Visibility=Visibility.Visible;layout(new Size(760,480));
            if(viewport.ScrollableHeight<=0)throw new Exception("Small Play windows cannot scroll to their content.");
        } finally {journey.Visibility=oldJourney;tuning.IsExpanded=oldTuning;playOptionTabs.SelectedIndex=oldTab;}
    }
    void TestHeroArtwork() {
        var scene=Find<Grid>("HeroScene");
        var sun=Find<System.Windows.Shapes.Ellipse>("HeroSun");var city=Find<System.Windows.Shapes.Path>("HeroSkyline");
        Rect bounds=new Rect(scene.RenderSize);
        var sunBounds=sun.TransformToAncestor(scene).TransformBounds(VisualTreeHelper.GetDescendantBounds(sun));
        var cityBounds=city.TransformToAncestor(scene).TransformBounds(VisualTreeHelper.GetDescendantBounds(city));
        bounds.Inflate(1,1);
        if(sunBounds.IsEmpty||cityBounds.IsEmpty||sunBounds.Width<=0||!bounds.Contains(sunBounds)||!bounds.Contains(cityBounds)||Math.Abs(sunBounds.Width-sunBounds.Height)>1)throw new Exception("Sun or skyline is cropped or distorted in the Play banner.");
        if(Math.Abs(cityBounds.Bottom-scene.ActualHeight)>1)throw new Exception("Skyline is not anchored to the banner bottom.");
        // Verify actual composed pixels, not only the transform: a cropped or
        // covered sun could otherwise pass a size-only layout assertion.
        var image=new System.Windows.Media.Imaging.RenderTargetBitmap((int)Math.Ceiling(scene.ActualWidth),(int)Math.Ceiling(scene.ActualHeight),96,96,PixelFormats.Pbgra32);
        image.Render(scene);byte[] pixel=new byte[4];
        image.CopyPixels(new Int32Rect((int)(sunBounds.X+sunBounds.Width/2),(int)(sunBounds.Y+sunBounds.Height/2),1,1),pixel,4,0);
        if(pixel[2]<=pixel[0])throw new Exception("The banner's sun is not visible in its rendered pixels.");
    }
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
        Find<Button>("HeroSecondary").Content="Prepare graphics";
        var state=Find<TextBlock>("FolderState");state.Foreground=(Brush)view.Resources[valid?"Sea":"Muted"];
        state.Text=valid?"Title found — Night Drive reads this folder without changing it.":"Choose the folder containing your title.";
        Find<TextBlock>("SharedState").Text=valid&&Directory.Exists(Path.Combine(Session(),"data"))?"This launcher’s saves are ready.":"";
        Find<Button>("Launch").IsEnabled=valid&&!busy;status.Text=valid?"Ready to play":"Choose your title folder";
        RefreshCacheUsage();
    }
    bool FirstRun() {
        if(!GameLocation.Valid(game.Text.Trim()))return true;
        string session=Session();
        return !File.Exists(Path.Combine(session,"setup-complete"))&&
            !(Directory.Exists(Path.Combine(session,"data"))&&File.Exists(Path.Combine(session,"play.log")));
    }
    const string SettingsSearchHint="Search settings by name. Automatic lets Night Drive choose.";
    void AddExpertSettings(Panel page) {
        var body=new StackPanel();
        var expander=new Expander {Header="Expert settings",Content=body};
        page.Children.Add(new Border {Style=(Style)view.Resources["Card"],Child=expander});
        var filter=new TextBox {Margin=new Thickness(0,6,0,12)};
        System.Windows.Automation.AutomationProperties.SetName(filter,"Search Expert settings");
        body.Children.Add(new TextBlock {Text=SettingsSearchHint,Style=(Style)view.Resources["Hint"]});
        body.Children.Add(filter);
        var entries=new List<KeyValuePair<string,StackPanel>>();
        Action<string,string,string[]> add=(key,title,values)=>{
            var row=new StackPanel();body.Children.Add(row);form=row;Choice(key,title,values);
            entries.Add(new KeyValuePair<string,StackPanel>(title+" "+key,row));
        };
        add("LARP_TEXTURE_DETAIL","Streamed texture detail",new[]{"Automatic|","Full|full","One level lower|1","Two levels lower|2"});
        add("LARP_BYTE_VIEWS","Buffer views",new[]{"Automatic|","Use element offsets|0"});

        add("LARP_NIGHTDRIVE_MIPS_READ_POOL","Reuse streamed texture read buffers",new[]{"Automatic|","On|1","Off|0"});
        add(MipAheadBudgetSwitch,"Mip-worker byte budget",new[]{"Automatic (64 MiB)|","32 MiB|32","128 MiB|128","256 MiB|256","512 MiB|512"});
        add(AsyncResidencySwitch,"Async texture residency (experimental)",new[]{"Off|0","On|1"});
        add("LARP_NIGHTDRIVE_MIPS_KEEP_REUSED","Prefer keeping frequently reloaded textures",new[]{"Automatic|","On|1","Off|0"});
        add("LARP_SKIP_BINK","Startup videos",new[]{"Play|0","Skip|1"});
        // Measurement only: these make the runtime log where a frame's time
        // goes, and both cost frame time themselves, so they stay off unless
        // asked for. LARP_CARD_TIMES also needs no extra build.
        add("LARP_DRAW_TIMES","Log per-draw CPU timings",new[]{"Off|","On|1"});
        add("LARP_CARD_TIMES","Log GPU time by kind of work",new[]{"Off|","On|1"});
        add(AudioDeliveryCapture.Choice,"Record Windows audio diagnostics",new[]{"Off|0","Next session: first two minutes|1"});
        choices[AudioDeliveryCapture.Choice].ToolTip="Records Windows audio events for troubleshooting during the next session. No sound content is recorded or uploaded.";
        add("LARP_AUDIO_DIAGNOSTICS","Record audio processing diagnostics",new[]{"Off|0","On|1"});
        choices["LARP_AUDIO_DIAGNOSTICS"].ToolTip="Adds decoder and mixer timing reports to Activity for troubleshooting. No sound content is recorded. Leave this off for normal play.";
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
    // The cache folder is shown in full because its path is the whole point of the setting:
    // a truncating box would hide which drive the cache is on.
    void CacheFolderRow(StackPanel body) {
        titles[CacheKey]="Cache folder";
        var row=new WrapPanel();
        cacheShown=new TextBox {Text=LarpCacheLocation.Display(cacheFolder),IsReadOnly=true,Width=430,TextWrapping=TextWrapping.NoWrap,
            ToolTip="Where this title\u2019s decoded textures and graphics caches are kept."};
        System.Windows.Automation.AutomationProperties.SetName(cacheShown,"Cache folder");
        row.Children.Add(cacheShown);
        Button(row,"Change…",()=>ChooseCacheFolder());
        Button(row,"Use default",()=>SetCacheFolder("",false));
        body.Children.Add(row);
        // A multi-gigabyte copy reports here, with a way out, so moving the cache never
        // looks like a frozen window.
        cacheProgress=new ProgressBar {Minimum=0,Maximum=1,Value=0,Height=6,Margin=new Thickness(0,4,0,2),
            Visibility=Visibility.Collapsed,Foreground=(Brush)view.Resources["Accent"]};
        System.Windows.Automation.AutomationProperties.SetName(cacheProgress,"Cache copy progress");
        body.Children.Add(cacheProgress);
        var bar=new WrapPanel();
        cacheCancelButton=new Button {Content="Stop copying",Margin=new Thickness(0,4,6,4),Padding=new Thickness(10,4,10,4),
            Visibility=Visibility.Collapsed};
        cacheCancelButton.Click+=(s,e)=>Guard(CancelCacheMove);
        System.Windows.Automation.AutomationProperties.SetHelpText(cacheCancelButton,
            "Stop the copy. The cache stays in its current folder, and the setting goes back to it.");
        bar.Children.Add(cacheCancelButton);
        body.Children.Add(bar);
        cacheUsage=new TextBlock {Style=(Style)view.Resources["Hint"],Text=""};
        body.Children.Add(cacheUsage);
        RefreshCacheUsage();
    }
    void RefreshCacheUsage() {
        if(cacheUsage==null)return;
        int generation=++cacheUsageGeneration;
        if(!GameLocation.Valid(game.Text.Trim())) {cacheUsage.Text="";return;}
        string root;
        try {root=CacheRoot(Session());} catch(Exception error) {cacheUsage.Text=error.Message;return;}
        // The store holds six figures of files, so its size is measured off the UI thread.
        // Until it arrives the row still says which folder is in use, which is the part
        // that matters when the question is "which drive is this on".
        string shown=root;
        cacheUsage.Text="Using "+shown;
        Task.Run(()=>LarpCacheLocation.SizeOf(shown)).ContinueWith(task=>{
            if(task.IsFaulted||generation!=cacheUsageGeneration||cacheUsage==null)return;
            // Dispatched through the window so this also works before a message loop is
            // running, which is the case in the self-test.
            view.Dispatcher.BeginInvoke(new Action(()=>{
                if(generation==cacheUsageGeneration&&cacheUsage!=null)cacheUsage.Text=$"Using {Group(task.Result)} in {shown}";
            }));
        });
    }
    int cacheUsageGeneration;
    static string Group(long bytes) {
        if(bytes<1024)return bytes+" bytes";
        if(bytes<1024L*1024)return $"{bytes/1024.0:N0} KB";
        if(bytes<1024L*1024*1024)return $"{bytes/(1024.0*1024):N1} MB";
        return $"{bytes/(1024.0*1024*1024):N1} GB";
    }
    // Changing the folder is a settings change like any other, so it is stored and applied by
    // the same path. An existing cache is offered for carrying over, because starting from an
    // empty folder would rebuild everything that was already prepared.
    void ChooseCacheFolder() {
        if(!GameLocation.Valid(game.Text.Trim())) {status.Text="Select a title folder first.";return;}
        string start=LarpCacheLocation.Folder(cacheFolder)??AppRoot;
        string chosen=ChooseFolder("Select the folder to keep decoded textures and graphics caches in",start);
        if(chosen==null)return;
        SetCacheFolder(chosen,true);
    }
    void SetCacheFolder(string chosen,bool askAboutMove) {
        string error=chosen.Length==0?null:LarpCacheLocation.Reject(chosen,AppRoot);
        if(error!=null) {status.Text=error;return;}
        string previousStored=cacheFolder;
        string previousRoot=CacheRoot(Session());
        cacheFolder=chosen;
        if(cacheShown!=null)cacheShown.Text=LarpCacheLocation.Display(cacheFolder);
        string target=CacheRoot(Session());
        SettingsEdited();
        if(askAboutMove&&String.Equals(previousRoot,target,StringComparison.OrdinalIgnoreCase)==false)
            MoveOrRevert(previousRoot,target,previousStored);
        else RefreshCacheUsage();
    }
    // The choice only stands once the cache is actually there. A cancelled or failed move
    // must not leave the setting pointing at a folder the game was never told about.
    async void MoveOrRevert(string from,string to,string previousStored) {
        bool moved;
        try {moved=await OfferCacheMove(from,to);}
        catch(Exception error) {
            // The move continues after the click handler returns, so a failure here has no
            // Guard above it any more and would otherwise surface as an unhandled exception.
            status.Text="The cache could not be moved: "+error.Message;
            moved=false;
        }
        if(!moved) {
            cacheFolder=previousStored;
            if(cacheShown!=null)cacheShown.Text=LarpCacheLocation.Display(cacheFolder);
            SettingsEdited();
        }
        RefreshCacheUsage();
    }
    // Returns true when the cache is at the new folder (moved, or nothing to move), and
    // false when the person backed out and the setting should stay where it was.
    async Task<bool> OfferCacheMove(string from,string to) {
        if(!Directory.Exists(from))return true;
        long size=await Task.Run(()=>LarpCacheLocation.SizeOf(from));
        if(size==0)return true;
        long free=LarpCacheLocation.FreeBytes(to);
        if(free>=0&&free<size) {
            status.Text=$"Not enough space at {to}: {Group(size)} of cache but only {Group(free)} free. The cache stays where it is until you apply.";
            return false;
        }
        var answer=MessageBox.Show(view,
            $"Carry the existing {Group(size)} of prepared graphics to the new folder?\n\n"+
            "If you skip this, the new folder starts empty and the game rebuilds what it needs.",
            "Move prepared graphics",MessageBoxButton.YesNo,MessageBoxImage.Question);
        if(answer!=MessageBoxResult.Yes)return false;
        return await RunCacheMove(from,to,size)==CacheMoveOutcome.Moved;
    }
    enum CacheMoveOutcome { Moved,Cancelled,Failed }
    // The copy itself runs off the UI thread with a visible bar and a way out, so a
    // multi-gigabyte move never looks like the window has stopped responding.
    async Task<CacheMoveOutcome> RunCacheMove(string from,string to,long size) {
        using(var cancel=new CancellationTokenSource()) {
            cacheCancel=cancel;
            if(cacheProgress!=null) {
                cacheProgress.Visibility=Visibility.Visible;
                cacheProgress.Minimum=0;cacheProgress.Maximum=1;cacheProgress.Value=0;
            }
            if(cacheCancelButton!=null)cacheCancelButton.Visibility=Visibility.Visible;
            Find<Button>("Launch").IsEnabled=false;
            status.Text=$"Moving {Group(size)} of prepared graphics…";
            string lastUpdate="";
            IProgress<(long Done,long Total)> progress=new Progress<(long Done,long Total)>(report=>{
                if(cacheProgress!=null) {
                    cacheProgress.Maximum=Math.Max(1,report.Total);
                    cacheProgress.Value=Math.Min(report.Done,report.Total);
                }
                string now=$"{Group(report.Done)} of {Group(report.Total)}";
                if(now!=lastUpdate) {lastUpdate=now;status.Text=$"Moving prepared graphics — {now}";}
            });
            try {
                var token=cancel.Token;
                await Task.Run(()=>LarpCacheLocation.Move(from,to,(done,total)=>progress.Report((done,total)),token),token);
                Activity($"{Group(size)} of prepared graphics moved to {to}");
                status.Text="Moved the prepared graphics to the new folder.";
                return CacheMoveOutcome.Moved;
            } catch(OperationCanceledException) {
                status.Text="Copy stopped. The cache stays where it was.";
                return CacheMoveOutcome.Cancelled;
            } catch(Exception error) {
                status.Text="The cache could not be moved: "+error.Message;
                return CacheMoveOutcome.Failed;
            } finally {
                cacheCancel=null;
                if(cacheProgress!=null)cacheProgress.Visibility=Visibility.Collapsed;
                if(cacheCancelButton!=null)cacheCancelButton.Visibility=Visibility.Collapsed;
                Find<Button>("Launch").IsEnabled=GameLocation.Valid(game.Text.Trim())&&!busy;
            }
        }
    }
    void CancelCacheMove() {
        var cancel=cacheCancel;
        if(cancel==null)return;
        status.Text="Stopping the copy…";
        try {cancel.Cancel();} catch(ObjectDisposedException) {}
    }
    CancellationTokenSource cacheCancel;
    ProgressBar cacheProgress;
    Button cacheCancelButton;
    void AddModSettings(StackPanel settings) {
        var loaderCard=Card(settings);form=loaderCard;Heading("Loaders — next Play launch");
        var columns=new Grid();columns.ColumnDefinitions.Add(new ColumnDefinition());columns.ColumnDefinitions.Add(new ColumnDefinition());
        form=new StackPanel {Margin=new Thickness(0,0,12,0)};columns.Children.Add(form);
        Choice(NativeModsSwitch,"Native DLL / ASI mods","Enabled|","Disabled|1");
        form=new StackPanel();Grid.SetColumn(form,1);columns.Children.Add(form);
        Choice(ViseChoice,"VISE script extender","Off|0","On (requires installation)|1");loaderCard.Children.Add(columns);
        loaderCard.Children.Add(new TextBlock {Style=(Style)view.Resources["Hint"],Text="Loader choices are separate from each file’s enabled state. Apply changes before Play. Graphics preparation always runs without mods."});
        form=Card(settings);Heading("Installed mods & scripts");
        var add=new WrapPanel();Button(add,"Add native mods…",AddNativeMods);Button(add,"Add VISE plugins…",()=>AddViseFiles(false));Button(add,"Add Luau scripts…",()=>AddViseFiles(true));Button(add,"Install / update VISE…",InstallVise);form.Children.Add(add);
        modsPage=new ModsPage(view,LarpMods.Vise.Home(AppRoot),Path.Combine(AppRoot,"removed-mods"),()=>busy,RunModJob,
            ()=>"Native loader: "+(Get(NativeModsSwitch)=="1"?"disabled":"enabled")+"  •  VISE: "+(LarpMods.Vise.IsInstalled(LarpMods.Vise.Home(AppRoot))?(Get(ViseChoice)=="1"?"installed / enabled":"installed / off"):"not installed"));
        form.Children.Add(modsPage.View);
        var help=new StackPanel();help.Children.Add(new TextBlock {Style=(Style)view.Resources["Hint"],Text="Download the official Windows Runner Bundle using VISE releases, extract it separately, then choose Install / update VISE. Installation verifies checksums and preserves settings and custom files. VISE must be installed and its loader switched On for plugins and scripts to run. Native mods use larp’s shared per-user folder. Only install code you trust: mods run with your Windows account’s access."});
        var folders=new WrapPanel();Button(folders,"VISE releases",()=>Process.Start(new ProcessStartInfo(LarpMods.ReleasesUrl){UseShellExecute=true}));Button(folders,"Open native mods folder",()=>OpenModFolder(LarpMods.ModsRoot()));Button(folders,"Open VISE folder",()=>OpenModFolder(LarpMods.Vise.Home(AppRoot)));help.Children.Add(folders);
        form.Children.Add(new Expander {Header="Setup help & folders",Content=help});
    }
    void OpenModFolder(string path) {
        Directory.CreateDirectory(path);
        Process.Start(new ProcessStartInfo("explorer.exe"){Arguments=Quote(path),UseShellExecute=true});
    }
    void AddNativeMods() {
        if(busy)return;
        var chooser=new Microsoft.Win32.OpenFileDialog {Filter="Native mods (*.dll;*.asi)|*.dll;*.asi",Multiselect=true};
        if(chooser.ShowDialog(view)!=true)return;
        var files=chooser.FileNames;
        RunModJob("Adding native mods",log=>Task.Run(()=> {
            string root=LarpMods.ModsRoot();Directory.CreateDirectory(root);LarpMods.Enumerate(root);
            foreach(string source in files) {
                string name=Path.GetFileName(source),extension=Path.GetExtension(name);
                if(!extension.Equals(".dll",StringComparison.OrdinalIgnoreCase)&&!extension.Equals(".asi",StringComparison.OrdinalIgnoreCase))throw new IOException("Choose DLL or ASI mod files.");
                if(File.Exists(Path.Combine(root,name)+LarpMods.DisabledSuffix))throw new IOException("A disabled copy of "+name+" already exists. Enable that copy in Manage native mods instead.");
                File.Copy(source,Path.Combine(root,name),false);log("Added "+name);
            }
        }));
    }
    void InstallVise() {
        if(busy)return;
        string bundle=ChooseFolder("Select the extracted VISE Windows Runner Bundle","");
        if(bundle==null)return;
        string runtime=LarpRuntimeStore.Resolve(AppRoot),home=LarpMods.Vise.Home(AppRoot);
        RunModJob("Installing VISE",async log=> {
            if(LarpMods.Vise.IsInstalled(home))await Task.Run(()=>LarpMods.Vise.CaptureRuntimeChanges(home,runtime,log));
            var result=await LarpMods.Vise.InstallViseAsync(bundle,home,runtime,log);
            await LarpMods.Vise.SynchronizeRuntimeAsync(home,runtime,log);
            log("VISE installed. Select On in Settings → Mods and apply it before Play.");
        });
    }
    // Installation and large VFS copies never run on WPF's dispatcher. Progress is
    // posted into Activity while the user can still see that the operation is alive.
    async void RunModJob(string name,Func<Action<string>,Task> job) {
        if(busy)return;
        busy=true;SetWorkPagesEnabled(false);Find<Button>("Launch").IsEnabled=false;
        Navigate(ModsTab);status.Text=name+"…";modsPage.ReportOperation(status.Text,true);
        var progress=new Progress<string>(line=> {Activity(line);status.Text=line;modsPage.ReportOperation(line,true);});
        try {
            if(LarpMods.Vise.IsRuntimeImageRunning(LarpRuntimeStore.Resolve(AppRoot)))throw new IOException("Close the title before changing installed mods.");
            Directory.CreateDirectory(AppRoot);
            using(var lease=GameLocation.Valid(game.Text.Trim())?Lease(Session()):new FileStream(Path.Combine(AppRoot,"mods.lock"),FileMode.OpenOrCreate,FileAccess.ReadWrite,FileShare.None))
                await job(line=>((IProgress<string>)progress).Report(line));
            status.Text=name+" complete.";Activity(status.Text);
        } catch(Exception error) {status.Text=error.Message;Activity(error.ToString());}
        finally {busy=false;SetWorkPagesEnabled(true);Find<Button>("Launch").IsEnabled=GameLocation.Valid(game.Text.Trim());modsPage.ReportOperation(status.Text,false);modsPage.Refresh();}
    }
    void AddViseFiles(bool scripts) {
        if(busy)return;
        string home=LarpMods.Vise.Home(AppRoot);
        if(!LarpMods.Vise.IsInstalled(home))throw new IOException("Install VISE before adding its plugins or scripts.");
        string extension=scripts?".luau":".asi";
        var chooser=new Microsoft.Win32.OpenFileDialog {Filter=scripts?"Luau scripts (*.luau)|*.luau":"VISE plugins (*.asi)|*.asi",Multiselect=true};
        if(chooser.ShowDialog(view)!=true)return;
        var files=chooser.FileNames;
        RunModJob(scripts?"Adding Luau scripts":"Adding VISE plugins",log=>Task.Run(()=> {
            var items=scripts?LarpMods.Vise.EnumerateScripts(home):LarpMods.Vise.EnumeratePlugins(home);
            Directory.CreateDirectory(items.ActiveDirectory);
            foreach(string source in files) {
                string name=Path.GetFileName(source);
                if(!Path.GetExtension(name).Equals(extension,StringComparison.OrdinalIgnoreCase))throw new IOException("Choose "+extension+" files.");
                if(items.Disabled.Contains(name,StringComparer.OrdinalIgnoreCase)||items.Conflicts.Contains(name,StringComparer.OrdinalIgnoreCase))throw new IOException("A disabled or conflicting copy of "+name+" already exists. Use Manage to enable the existing copy.");
                File.Copy(source,Path.Combine(items.ActiveDirectory,name),false);log("Added "+name);
            }
        }));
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
    Button Button(Panel p,string text,Action action) {var button=new Button {Content=text,Margin=new Thickness(0,4,6,4),Padding=new Thickness(10,4,10,4)};button.Click+=(s,e)=>Guard(action);p.Children.Add(button);return button;}
    void Guard(Action action) {try{action();}catch(Exception e){status.Text=e.Message;}}
    void Set(string key,string value) {var box=choices[key];foreach(ComboBoxItem item in box.Items)if((string)item.Tag==value){box.SelectedItem=item;break;}if(numberEditors.TryGetValue(key,out var editor))editor.Refresh();}
    string Get(string key) {return (string)((ComboBoxItem)choices[key].SelectedItem).Tag;}
    Dictionary<string,string> PresetSettings(int index) {
        // Mods are independent of graphics presets: changing Quality/Balanced must
        // never enable executable plugins or discard the player's mod preferences.
        var values=choices.Where(pair=>pair.Key!=NativeModsSwitch&&pair.Key!=ViseChoice)
            .ToDictionary(pair=>pair.Key,pair=>(string)((ComboBoxItem)pair.Value.Items[0]).Tag);
        values["LARP_RESOLUTION"]=index==0?"1440p":"1080p";
        values["LARP_UPSCALER_SCALE"]=index==1?"balanced":"quality";
        values["LARP_UPSCALER"]="dittosr";
        values["LARP_FRAME_GENERATION"]="2x";
        values["LARP_FRAME_GENERATOR"]="dlss";
        if(index==2)values["console"]="series-s";
        if(index<2) {
            values["LARP_REFLEX"]="off";

        }
        if(index==0) {
            values["LARP_FRAME_RATE"]="120";values["LARP_DISPLAY_MODE"]="borderless";values["LARP_HDR"]="1";
            values["LARP_DSTORAGE_STAGING_MB"]="384"; // Decompression threads stay automatic (unset).
            values["LARP_CONTROLS"]="pad";values["LARP_PROMPTS"]="xbox";
            values["LARP_TEXTURE_DETAIL"]="full";values["LARP_BYTE_VIEWS"]="0";
            values["LARP_NIGHTDRIVE_MIPS_READ_POOL"]="1";values["LARP_NIGHTDRIVE_MIPS_KEEP_REUSED"]="1";values[AsyncResidencySwitch]="1";
            values["pipeline-scope"]="slow";
        }
        return values;
    }
    void Defaults(bool balanced, bool lowerMemory=false) {
        restoring=true;
        try {
            // Storage location is independent of preset selection.
            foreach(var setting in PresetSettings(balanced?1:lowerMemory?2:0))Set(setting.Key,setting.Value);
        } finally {restoring=false;}
    }
    // The keys whose current value differs from the last applied one, in the order the
    // page shows them. Used for the "not applied yet" note and for naming what a profile
    // or preset actually changed.
    List<string> Pending() {
        if(applied==null)return new List<string>();
        var changed=choices.Keys.Where(k=>applied.TryGetValue(k,out var was)?was!=Get(k):true).ToList();
        if(!String.Equals(appliedCacheFolder,cacheFolder,StringComparison.OrdinalIgnoreCase))changed.Add(CacheKey);
        return changed;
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
        applied=Snapshot();
        appliedCacheFolder=cacheFolder;
        appliedPreset=CustomPreset;
        for(int i=0;i<CustomPreset;i++) {
            if(PresetSettings(i).All(setting=>applied[setting.Key]==setting.Value)) {appliedPreset=i;break;}
        }
        preset.SelectedIndex=appliedPreset;
        activePresetLabel.Text="Active settings: "+PresetNames[appliedPreset];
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
        string previousCacheFolder=cacheFolder;
        restoring=true;
        try {
            foreach(var setting in profile.Elements("setting")) {
                string key=(string)setting.Attribute("key")??"";
                IntChoice spec;
                if(key==CacheKey) {cacheFolder=(setting.Value??"").Trim();if(cacheShown!=null)cacheShown.Text=LarpCacheLocation.Display(cacheFolder);}
                else if(extraNumbers.ContainsKey(key))RestoreExtraNumber(key,setting.Value);
                else if(numericChoices.TryGetValue(key,out spec))RestoreNumericChoice(key,spec,setting.Value);
                else if(choices.ContainsKey(key))Set(key,setting.Value);
            }
        } finally {restoring=false;}
        foreach(var editor in numberEditors.Values)editor.Refresh();
        if(!String.Equals(previousCacheFolder,cacheFolder,StringComparison.OrdinalIgnoreCase))RefreshCacheUsage();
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
        return choices.Keys.Select(k=>new XElement("setting",new XAttribute("key",k),Get(k)))
            .Concat(new[]{new XElement("setting",new XAttribute("key",CacheKey),cacheFolder)});
    }
    void SaveProfile() {
        ValidateNumberEdits();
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
    // Derived data goes under the session unless a folder was chosen. The runtime treats
    // LARP_CACHE_DIR as a runtime-only path, so a cache kept elsewhere still counts as the
    // same warm cache rather than a new one.
    string CacheRoot(string session) {
        string chosen=LarpCacheLocation.Root(cacheFolder,GameLocation.Key(game.Text.Trim()));
        return chosen??Path.Combine(session,"cache");
    }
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
        return log=> {
            string root=LarpRuntimeStore.VendorRoot(AppRoot);
            VendorSetup.Ensure(root,LarpSetup.Plan(up,fg,generator,sdl,
                up==""||(fg!="off"&&generator=="")?LarpSetup.NvidiaOnly():null),log,true);
            LarpSetup.ConfigureDitto(root,fg,generator);
        };
    }
    ProcessStartInfo Plan(bool warm,bool shaders=false,string shaderSource=null) {
        string session=Session(), runtime=LarpRuntimeStore.Resolve(AppRoot),runtimeDir=Path.GetDirectoryName(runtime);
        string up=Get("LARP_UPSCALER");
        var p=new ProcessStartInfo(runtime,"run "+Quote(Path.Combine(game.Text.Trim(),"game_scarlett_master.exe"))+" --console "+Get("console")+" --execute") {WorkingDirectory=session,UseShellExecute=false,RedirectStandardError=true,RedirectStandardOutput=true,CreateNoWindow=true};
        foreach(var key in p.EnvironmentVariables.Keys.Cast<string>().Where(k=>k.StartsWith("VICTORY_",StringComparison.OrdinalIgnoreCase)||k.StartsWith("LARP_",StringComparison.OrdinalIgnoreCase)).ToArray())p.EnvironmentVariables.Remove(key);
        foreach(var key in choices.Keys.Where(k=>k.StartsWith("LARP_"))) {string value=Get(key);if(value!=""&&!(up=="off"&&key=="LARP_UPSCALER_SCALE"))p.EnvironmentVariables[key]=value;}
        p.EnvironmentVariables["NIGHTDRIVE_TITLE_SETTINGS"]=string.Join(";",choices.Keys.Where(k=>k.StartsWith("title:")&&Get(k)!="").OrderBy(k=>k,StringComparer.Ordinal).Select(k=>k+"="+Get(k)));
        foreach(var key in new[]{"--stream-budget","--card-budget"}) {string value=Get(key);if(value!="")p.Arguments+=" "+key+" "+value;}
        string cache=CacheRoot(session);
        p.EnvironmentVariables["LARP_CACHE_DIR"]=cache;
        p.EnvironmentVariables["LARP_PIPELINE_CACHE_DIR"]=Path.Combine(cache,"pipelines");
        p.EnvironmentVariables["LARP_GAME_DIR"]=game.Text.Trim();p.EnvironmentVariables["LARP_DATA_DIR"]=Path.Combine(session,"data");
        p.EnvironmentVariables["LARP_SHADER_REPLACE"]=Path.Combine(runtimeDir,"shader-replace");
        p.EnvironmentVariables[ListOnlySwitch]="1";
        if(!warm&&Get(PlayPipelineQueue)=="early")p.EnvironmentVariables[EarlyPlaySwitch]="1";
        // The vendor components load from the shared folder, not this build's copy.
        string vendor=LarpRuntimeStore.VendorRoot(AppRoot);
        p.EnvironmentVariables["LARP_DLSS_PATH"]=Path.Combine(vendor,"dlss");
        p.EnvironmentVariables["LARP_FSR_PATH"]=Path.Combine(vendor,"fsr");
        p.EnvironmentVariables["LARP_DITTOSR_PATH"]=Path.Combine(vendor,"dittosr");
        p.EnvironmentVariables["LARP_STREAMLINE_DIR"]=Path.Combine(vendor,"streamline");
        if(Get("controller-backend")=="sdl"&&Get("LARP_CONTROLS")!="mnk")p.EnvironmentVariables["LARP_SDL_PATH"]=Path.Combine(vendor,"sdl");
        p.EnvironmentVariables["LARP_LOG"]="info";
        // Preparation maps the title through the same `run` command as Play. Neither
        // native mods nor VISE hooks belong in that non-interactive operation.
        if(warm)p.EnvironmentVariables[NativeModsSwitch]="1";
        p.EnvironmentVariables.Remove("VISE_DISABLE_BOOTSTRAP");
        LarpMods.Vise.ApplyEnvironment(p,!warm&&Get(ViseChoice)=="1");
        p.EnvironmentVariables["VISE_GAME_DIR"]=game.Text.Trim();
        p.EnvironmentVariables["LARP_CONTROLS_INI"]=Path.Combine(session,"controls.ini");
        if(warm)p.EnvironmentVariables["LARP_NIGHTDRIVE_BACKGROUND_PREP"]="1";
        if(shaderSource!=null) {
            if(!Directory.Exists(shaderSource))throw new IOException("Choose a folder containing the shader files.");
            p.EnvironmentVariables["LARP_NIGHTDRIVE_SHADER_SOURCE"]=Path.GetFullPath(shaderSource);
        } else if(warm) {
            if(shaders)p.EnvironmentVariables["LARP_NIGHTDRIVE_SHADERS_ONLY"]="1";
            else p.EnvironmentVariables["LARP_PRELOAD"]="1";
            string scope=Get("pipeline-scope");
            if(scope!="known")p.EnvironmentVariables["LARP_NIGHTDRIVE_PIPELINE_LIST"]=Path.Combine(cache,"pipelines",scope+"-pipelines.bin");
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
                new XElement("arguments",plan.Arguments),string.IsNullOrEmpty(Env.Of(plan,"NIGHTDRIVE_TITLE_SETTINGS"))?null:new XElement("title-settings",Env.Of(plan,"NIGHTDRIVE_TITLE_SETTINGS")),new XElement("catalog",hash(list)),new XElement("inputs",hash(Path.Combine(Path.GetDirectoryName(list),Catalog[1]))),
                plan.EnvironmentVariables.Keys.Cast<string>().Where(k=>k.StartsWith("LARP_")&&k!="LARP_PRELOAD"&&k!="LARP_NIGHTDRIVE_PIPELINE_LIST"&&k!="LARP_NIGHTDRIVE_BACKGROUND_PREP"&&k!=EarlyPlaySwitch&&k!=AsyncResidencySwitch&&k!=MipAheadBudgetSwitch&&k!=NativeModsSwitch)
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
        string file=Path.Combine(CacheRoot(Session()),"pipelines",scope=="known"?Catalog[0]:scope+"-pipelines.bin");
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

    string RecipeImportStatus(string catalog) {
        string scope=Get("pipeline-scope");
        return File.Exists(Path.Combine(catalog,scope=="known"?Catalog[0]:scope+"-pipelines.bin"))
            ?"Recipes added. Use Prepare pipelines to compile the selected scope for this PC."
            :"Recipes added. The selected scope has no recipe list; choose Known startup pipelines to prepare the imported recipes.";
    }

    async void TransferRecipePack(bool import) {
        if(busy)return;
        bool started=false;
        try {
            string session=Session(),gameFolder=game.Text.Trim(),title=Path.Combine(gameFolder,"game_scarlett_master.exe");
            const string formats="Shareable recipes, no shader files (*.vlarp)|*.vlarp|Private backup, includes shader inputs (*.ndrecipes)|*.ndrecipes";
            Microsoft.Win32.FileDialog dialog=import?(Microsoft.Win32.FileDialog)new Microsoft.Win32.OpenFileDialog():new Microsoft.Win32.SaveFileDialog {FileName="Night Drive recipes",OverwritePrompt=true};
            dialog.Title=import?"Import recipes (select created-pipelines.bin for an older folder backup)":"Export recipes";
            dialog.Filter=import?"All recipe files|*.vlarp;*.ndrecipes;created-pipelines.bin|"+formats+"|Older folder backup (created-pipelines.bin)|created-pipelines.bin":formats;
            if(dialog.ShowDialog(view)!=true)return;
            string file=dialog.FileName;
            bool privateBackup=Path.GetExtension(file).Equals(".ndrecipes",StringComparison.OrdinalIgnoreCase);
            if(!import&&!privateBackup&&!Path.GetExtension(file).Equals(".vlarp",StringComparison.OrdinalIgnoreCase))
                throw new IOException("Use .vlarp for shareable recipes or .ndrecipes for a private backup.");
            busy=started=true;
            SetWorkPagesEnabled(false);
            Find<Button>("Launch").IsEnabled=false;
            status.Text=import?"Importing recipes…":"Exporting recipes…";
            string catalogFolder=Path.Combine(CacheRoot(session),"pipelines");
            await Task.Run(()=> {
                using(Lease(session)) {
                    string catalog=catalogFolder;
                    if(!import) {
                        if(privateBackup)LarpRecipePack.ExportPrivate(catalog,title,file);
                        else LarpRecipePack.Export(catalog,title,file);
                        return;
                    }
                    ImportRecipePack(AppRoot,session,gameFolder,title,catalog,file);
                }
            });
            status.Text=import?RecipeImportStatus(catalogFolder):
                privateBackup?"Private backup saved. Do not share it: it contains shader inputs.":"Shareable recipes saved without shader files.";
        } catch(Exception ex) {status.Text=ex.Message;}
        finally {
            if(started) {
                busy=false;
                SetWorkPagesEnabled(true);
                Find<Button>("Launch").IsEnabled=GameLocation.Valid(game.Text.Trim());
            }
        }
    }
    static void ImportRecipePack(string appRoot,string session,string gameFolder,string title,string catalog,string file) {
        if(Path.GetFileName(file).Equals(Catalog[0],StringComparison.OrdinalIgnoreCase)) {
            LarpRecipePack.Merge(Path.GetDirectoryName(file),catalog);return;
        }

        string scratch=Directory.CreateDirectory(Path.Combine(session,"pack-"+Guid.NewGuid().ToString("N"))).FullName;
        try {
            string stage=Directory.CreateDirectory(Path.Combine(scratch,"recipes")).FullName, refs=Path.Combine(scratch,"refs.txt");
            if(Path.GetExtension(file).Equals(".ndrecipes",StringComparison.OrdinalIgnoreCase)) {
                LarpRecipePack.StagePrivate(file,title,stage);
                LarpRecipePack.Merge(stage,catalog);return;
            }
            CheckPlain(file);
            LarpRecipePack.Stage(file,title,stage,refs);
            string shaderFile=Path.Combine(stage,Catalog[1]);
            var plan=new ProcessStartInfo(LarpRuntimeStore.Resolve(appRoot),"nightdrive-resolve-recipes "+Quote(gameFolder)+" "+Quote(refs)+" "+Quote(shaderFile)) {
                WorkingDirectory=session,UseShellExecute=false,RedirectStandardOutput=true,RedirectStandardError=true,CreateNoWindow=true
            };
            string log=Path.Combine(session,"recipe-import.log");
            if(Run(plan,log,_=>{},_=>{})!=0)throw new IOException("Could not resolve the pack’s shaders from this installation. No recipes were installed. See "+log);
            LarpRecipePack.Merge(stage,catalog);
        } finally {Directory.Delete(scratch,true);}
    }

    static bool SameFile(string a,string b) {
        if(!File.Exists(a)||!File.Exists(b))return false;
        CheckPlain(a);CheckPlain(b);
        if(new FileInfo(a).Length!=new FileInfo(b).Length)return false;
        using(var hash=System.Security.Cryptography.SHA256.Create())
        using(var left=File.OpenRead(a))using(var right=File.OpenRead(b))
            return hash.ComputeHash(left).SequenceEqual(hash.ComputeHash(right));
    }
    static void TestRecipeRoundTrip(string source,string gameFolder,string scratch,TextWriter log) {
        if(Directory.Exists(scratch)||File.Exists(scratch))throw new IOException("Use a new scratch folder for the recipe test.");
        Directory.CreateDirectory(scratch);
        try {
            string title=Path.Combine(gameFolder,"game_scarlett_master.exe"), target=Path.Combine(scratch,"cache","pipelines");
            string portable=Path.Combine(scratch,"test.vlarp"), backup=Path.Combine(scratch,"test.ndrecipes");
            Directory.CreateDirectory(target);
            string compiled=Path.Combine(target,"compiled-library");File.WriteAllText(compiled,"keep");
            LarpRecipePack.ExportPrivate(source,title,backup);
            ImportRecipePack(scratch,scratch,gameFolder,title,target,backup);
            foreach(string name in Catalog.Take(2).Concat(LarpRecipePack.Names.Skip(1))) {
                string original=Path.Combine(source,name);
                if(File.Exists(original)&&!File.Exists(Path.Combine(target,name)))throw new Exception("Private backup did not restore "+name);
            }
            log.WriteLine("Private backup exported and imported");log.Flush();
            LarpRecipePack.Export(target,title,portable);
            LarpRecipePack.Export(target,title,portable);
            ImportRecipePack(scratch,scratch,gameFolder,title,target,portable);
            log.WriteLine("Shareable pack exported, replaced and imported into a populated session");log.Flush();
            string empty=Path.Combine(scratch,"restored","pipelines");
            ImportRecipePack(scratch,scratch,gameFolder,title,empty,portable);
            foreach(string name in LarpRecipePack.Names.Where(n=>File.Exists(Path.Combine(target,n))))
                {
                    if(!SameFile(Path.Combine(target,name),Path.Combine(empty,name)))throw new Exception("Portable round trip changed "+name);
                    RequirePreparationRecipes(empty,Path.Combine(empty,name));
                }
            if(!File.Exists(Path.Combine(empty,Catalog[1]))||File.ReadAllText(compiled)!="keep")throw new Exception("Recipe transfer lost shader inputs or changed compiled files");
            log.WriteLine("Shareable pack restored all scopes and recovered shader inputs in an empty session");
            File.Delete(Path.Combine(target,Catalog[1]));
            ImportRecipePack(scratch,scratch,gameFolder,title,target,Path.Combine(source,Catalog[0]));
            if(!SameFile(Path.Combine(target,Catalog[0]),Path.Combine(empty,Catalog[0])))throw new Exception("Legacy folder recovery changed the startup recipes");
            RequirePreparationRecipes(target,Path.Combine(target,Catalog[0]));
            log.WriteLine("Older folder backup repaired a missing shader catalog; preparation checks pass");
        } finally {Directory.Delete(scratch,true);}
    }
    async void TransferSaves(bool restore) {
        if(busy)return;
        bool started=false;
        try {
            string session=Session();
            const string format="Night Drive save backup (*.ndsave)|*.ndsave";
            Microsoft.Win32.FileDialog dialog=restore?(Microsoft.Win32.FileDialog)new Microsoft.Win32.OpenFileDialog():
                new Microsoft.Win32.SaveFileDialog {FileName="Night Drive saves "+DateTime.Now.ToString("yyyy-MM-dd"),OverwritePrompt=true};
            dialog.Filter=format;dialog.DefaultExt=".ndsave";dialog.Title=restore?"Restore saves":"Back up saves";
            if(dialog.ShowDialog(view)!=true)return;
            string file=dialog.FileName;
            if(restore&&MessageBox.Show(view,"Restore these saves to the selected title folder’s launcher session? Current saves that would be replaced are backed up first.","Restore saves",MessageBoxButton.OKCancel,MessageBoxImage.Warning,MessageBoxResult.Cancel)!=MessageBoxResult.OK)return;
            busy=started=true;
            SetWorkPagesEnabled(false);
            Find<Button>("Launch").IsEnabled=false;
            status.Text=restore?"Restoring saves…":"Backing up saves…";
            var result=await Task.Run(()=> {
                using(Lease(session))return restore?LarpSaveBackup.Restore(session,file):(LarpSaveBackup.Export(session,file),(string)null);
            });
            RefreshGame();
            status.Text=restore?$"Restored {result.Item1} save file(s)."+(result.Item2==null?"":" Previous saves backed up in the session folder."):$"Backed up {result.Item1} save file(s).";
            Activity(status.Text+(result.Item2==null?"":" Recovery backup: "+result.Item2));
        } catch(Exception ex) {status.Text=ex.Message;}
        finally {
            if(started) {
                busy=false;
                SetWorkPagesEnabled(true);
                Find<Button>("Launch").IsEnabled=GameLocation.Valid(game.Text.Trim());
            }
        }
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
    static void RequirePreparationRecipes(string pipelines,string selected) {
        if(!File.Exists(Path.Combine(pipelines,Catalog[1])))throw new IOException("The shader catalog (created-shaders.bin) is missing. Use Import recipes to restore it.");
        string list=selected??Path.Combine(pipelines,Catalog[0]);
        if(!File.Exists(list))throw new IOException("The selected scope needs "+Path.GetFileName(list)+". Import that scope or choose another in Smoother play.");
    }
    readonly PreparationProgress preparationProgress=new PreparationProgress();
    readonly PreparationProgressView preparationActivity=new PreparationProgressView();
    readonly PreparationProgressView preparationPage=new PreparationProgressView();

    void ShowPreparationProgress() {preparationActivity.Update(preparationProgress);preparationPage.Update(preparationProgress);}
    async void Start(bool warm,bool shaders=false,string shaderSource=null) {
        if(busy)return;
        // Play uses what is on screen, so anything not applied yet is applied here rather
        // than silently launched with the previous settings. Nothing to do when there is
        // nothing pending, which is the normal case.

        var report=Find<TextBox>("Report");
        var updates=new ConcurrentQueue<string>();
        var timer=new DispatcherTimer {Interval=TimeSpan.FromMilliseconds(250)};
        if(warm){preparationProgress.Begin(shaders);ShowPreparationProgress();}
        Action flush=()=>{
            var text=new System.Text.StringBuilder();string next;
            while(updates.TryDequeue(out next)) {text.AppendLine(next);if(warm)preparationProgress.Observe(next);}
            if(warm)ShowPreparationProgress();
            if(text.Length==0)return;
            report.AppendText(text.ToString());
            // The complete output stays in the session log, not in the WPF text buffer.
            if(report.Text.Length>160000)report.Text=report.Text.Substring(report.Text.Length-120000);
            report.ScrollToEnd();
        };
        timer.Tick+=(s,e)=>flush();
        try {
            ValidateNumberEdits();
            if(Pending().Count!=0)ApplySettings(false);
            var plan=Plan(warm,shaders,shaderSource);var pipelines=Env.Of(plan, "LARP_PIPELINE_CACHE_DIR");
            string selected=Env.Of(plan, "LARP_NIGHTDRIVE_PIPELINE_LIST");
            if(warm&&!shaders&&shaderSource==null)RequirePreparationRecipes(pipelines,selected);
            SaveProfile();busy=true;SetWorkPagesEnabled(false);Find<Button>("Launch").IsEnabled=false;

            if(!warm){preparationActivity.View.Visibility=Visibility.Collapsed;preparationPage.View.Visibility=Visibility.Collapsed;}
            string log=Path.Combine(plan.WorkingDirectory,shaders?"shaders.log":warm?"prepare.log":"play.log");
            status.Text=shaders?"Preparing shaders…":warm?"Preparing pipelines…":"Running NightDrive…";
            OpenActivity();
            report.Text=status.Text+Environment.NewLine+log+Environment.NewLine;
            timer.Start();
            using(Lease(plan.WorkingDirectory)) {
                TitleSettingsFile.Apply(TitleSettingsFile.PathFor(game.Text.Trim(),plan.WorkingDirectory),Snapshot());
                var setup=DependencySetup(Path.GetDirectoryName(plan.FileName));
                bool vise=!warm&&Get(ViseChoice)=="1";
                string viseHome=LarpMods.Vise.Home(AppRoot);
                if(vise) {
                    var dependencies=setup;
                    setup=line=> {
                        dependencies(line);
                        if(!LarpMods.Vise.IsInstalled(viseHome))throw new IOException("Install the official VISE Runner Bundle in Settings → Mods before enabling VISE.");
                        if(!LarpMods.Vise.ProxyEnabled(viseHome))throw new IOException("The VISE loader is disabled in its folder. Enable xinput1_4.dll before Play.");
                        LarpMods.Vise.EnsureSynchronized(viseHome,plan.FileName,line);
                    };
                }
                if(!warm&&Get("pipeline-scope")=="all"&&selected==null)
                    updates.Enqueue("Using Known startup. Prepare All recorded for these settings to load that list at startup.");
                int exit;
                var audio=!warm&&Get(AudioDeliveryCapture.Choice)=="1"?new AudioDeliveryCapture(plan.WorkingDirectory,updates.Enqueue):null;
                try {exit=await Task.Run(()=>Run(plan,log,setup,line=>{updates.Enqueue(line);audio?.Observe(line);}));}
                finally {
                    if(audio!=null)await audio.StopAsync();
                    if(vise&&LarpMods.Vise.IsInstalled(viseHome))
                        await Task.Run(()=>LarpMods.Vise.CaptureRuntimeChanges(viseHome,plan.FileName,updates.Enqueue));
                }
                bool prepared=warm&&exit==0&&(shaders?File.ReadLines(log).Any(l=>l.Contains(shaderSource==null?"Night Drive: shader preparation finished":"Night Drive: shader folder preparation finished")):PipelinePreparationComplete(File.ReadLines(log)));
                if(warm){flush();preparationProgress.Finish(prepared);ShowPreparationProgress();}
                if(prepared&&!shaders&&Get("pipeline-scope")=="all")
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
        finally{timer.Stop();flush();if(warm&&preparationProgress.Active){preparationProgress.Finish(false);ShowPreparationProgress();}busy=false;SetWorkPagesEnabled(true);Find<Button>("Launch").IsEnabled=GameLocation.Valid(game.Text.Trim());}
    }
    static bool PipelinePreparationComplete(IEnumerable<string> lines) {
        bool finished=false, listComplete=false;
        foreach(string line in lines) {
            if(line.StartsWith("SAFE MODE",StringComparison.Ordinal))return false;
            if(WarmComplete(line))finished=true;
            if(WarmListComplete(line))listComplete=true;
        }
        return finished&&listComplete;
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
        AudioDeliveryCapture.SelfTest(AppRoot);
        PreparationProgress.SelfTest();
        if(Get(AudioDeliveryCapture.Choice)!="0"||Get("LARP_AUDIO_DIAGNOSTICS")!="0")
            throw new Exception("Audio capture must be off by default");
        if(new[]{"LARP_DRAW_TIMES","LARP_CARD_TIMES","LARP_DLSS_LOG","LARP_HAPTICS_LOG","LARP_PAD_EFFECTS_LOG","LARP_LOG_FRAME_TIMES","LARP_GPU_TIMING","LARP_D3D12_DEBUG","LARP_D3D12_DRED"}.Any(key=>Get(key)!=""&&Get(key)!="0"))
            throw new Exception("Diagnostic recording must be off by default");
        if(preparationActivity.View.Parent!=Find<StackPanel>("Page4")||preparationPage.View.Parent!=Find<StackPanel>("Page1"))throw new Exception("Preparation progress is not on both pages.");
        preparationProgress.Begin(false);preparationProgress.Observe("Preparing pipelines: 2 / 10");ShowPreparationProgress();
        if(preparationActivity.View.Visibility!=Visibility.Visible||preparationPage.View.Visibility!=Visibility.Visible)throw new Exception("Preparation progress is not visible.");
        preparationProgress.Finish(true);ShowPreparationProgress();
        preparationActivity.View.Visibility=Visibility.Collapsed;preparationPage.View.Visibility=Visibility.Collapsed;
        // Walk up the visual tree to prove a control really sits on the named page.
        Func<FrameworkElement,string,bool> inside=(element,name)=>{
            for(DependencyObject node=element;node!=null;node=VisualTreeHelper.GetParent(node))
                if(node is FrameworkElement fe&&fe.Name==name)return true;
            return false;
        };
        LarpSetup.Test();
        LarpMods.Vise.SelfTest();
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
        if(heapCard!=null&&!LogicallyInside(heapCard,settingPages["Performance"].View))throw new Exception("Shader heap card is not on the Performance page");
        if(!shaderHeap.Checked&&shaderHeap.Note==null)throw new Exception("Shader heap check neither read nor explained itself");
        var peek=new NvidiaShaderHeap();peek.Check(LarpRuntimeStore.Resolve(AppRoot));
        if(peek.Nvidia==false&&peek.Applicable)throw new Exception("Shader heap card would show without an NVIDIA card");
        if(view.Title!="Night Drive Launcher"||Find<Button>("NextStep")==null||Find<Border>("SetupJourney")==null)throw new Exception("Night Drive launcher shell not loaded");
        // All five tabs, not four. The old bound of 4 was why an off-by-one that sent
        // every job to the Controls tab instead of Activity went unnoticed: the loop
        // never visited the last tab, and no check asserted where a job navigates to.
        for(int i=0;i<TabCount;i++){Navigate(i);if(Find<StackPanel>("Page"+i).Visibility!=Visibility.Visible||!Equals(Find<Button>("Nav"+i).Tag,"on"))throw new Exception("Navigation failed for tab "+i);}
        if(Find<Button>("Nav"+ModsTab).Content as string!="Mods"||modsPage==null||!inside(modsPage.View,"Page"+ModsTab))throw new Exception("Dedicated mod manager is missing from its tab.");
        if(!inside(Find<Button>("HeroMods"),"Page0"))throw new Exception("Play-page Mods shortcut is missing.");
        Find<Button>("HeroMods").RaiseEvent(new RoutedEventArgs(System.Windows.Controls.Button.ClickEvent));
        if(Find<StackPanel>("Page"+ModsTab).Visibility!=Visibility.Visible)throw new Exception("Play-page Mods shortcut opens the wrong page.");
        NightDriveChrome.TestWorkAreas();
        TestPlayLayout();
        TestSettingsPages();
        SetWorkPagesEnabled(false);
        if(Find<StackPanel>("Page"+ModsTab).IsEnabled)throw new Exception("Mod changes remain enabled during Play.");
        SetWorkPagesEnabled(true);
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
            TestSettingPlans();
            TitleSettingsFile.Test(Path.Combine(tmp,"title-settings-test"));
            if(Env.Of(Plan(false),AudioDeliveryCapture.Choice)!=null)throw new Exception("Audio capture choice leaks into runtime settings");
            Set("LARP_AUDIO_DIAGNOSTICS","1");
            if(Env.Of(Plan(false),"LARP_AUDIO_DIAGNOSTICS")!="1")throw new Exception("Audio diagnostic opt-in was not forwarded.");
            Set("LARP_AUDIO_DIAGNOSTICS","0");
            // A graphics preset does not control executable mods. Preparation always
            // suppresses both loaders, even when Play was explicitly opted into them.
            Set(ViseChoice,"1");Set(NativeModsSwitch,"1");
            Defaults(true);
            if(Get(ViseChoice)!="1"||Get(NativeModsSwitch)!="1")throw new Exception("A preset changed mod preferences");
            Environment.SetEnvironmentVariable("VISE_DISABLE_BOOTSTRAP","1");
            try {
                var enabledMods=Plan(false);var preparingMods=Plan(true);
                if(Env.Of(enabledMods,LarpMods.Vise.NoBootstrapVariable)!=null||Env.Of(enabledMods,"VISE_DISABLE_BOOTSTRAP")!=null||Env.Of(preparingMods,LarpMods.Vise.NoBootstrapVariable)!="1"||Env.Of(preparingMods,NativeModsSwitch)!="1")throw new Exception("Mod isolation did not reach the launch plan");
            } finally {Environment.SetEnvironmentVariable("VISE_DISABLE_BOOTSTRAP",null);}
            Set(ViseChoice,"0");Set(NativeModsSwitch,"");
            TestRecovery(tmp);
            ModsPage.Test(Path.Combine(tmp,"mod-manager-tests"));
            modsPage.TestView(Path.Combine(tmp,"mod-manager-tests"));
            LarpSaveBackup.Test(tmp);
            LarpCacheLocation.Test(AppRoot);
            LarpRecipePack.Test(tmp);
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
            for(int i=0;i<3;i++) {
                Defaults(i==1, lowerMemory:i==2);
                var plan=Plan(false);
                var preparation=Plan(true);
                if(Get("LARP_UPSCALER")!="dittosr"||Env.Of(plan,EarlyPlaySwitch)!="1"||Env.Of(preparation,EarlyPlaySwitch)!=null)throw new Exception("Preset pipeline or upscaler default mismatch");
                if(Get("LARP_FRAME_GENERATION")!="2x"||Get("LARP_FRAME_GENERATOR")!="dlss"||Env.Of(plan,"LARP_FRAME_GENERATION")!="2x"||Env.Of(plan,"LARP_FRAME_GENERATOR")!="dlss")throw new Exception("Preset DLSS frame generation default mismatch");
                if(Get("console")!=(i==2?"series-s":"series-x")||Get("LARP_RESOLUTION")!=(i==0?"1440p":"1080p")||Get("LARP_UPSCALER_SCALE")!=(i==1?"balanced":"quality")||Env.Of(plan,"LARP_DSTORAGE_WORKERS")!=null||Env.Of(preparation,"LARP_DSTORAGE_WORKERS")!=null)throw new Exception("Preset display or decompression default mismatch");
                foreach(var launch in new[]{plan,preparation}) {
                    if(Env.Of(launch,"LARP_REFLEX")!=(i<2?"off":"on")||Env.Of(launch,"LARP_TEXTURE_AT_CACHE")!=null||new[]{"LARP_DRAW_TIMES","LARP_CARD_TIMES"}.Any(key=>Env.Of(launch,key)!=null)||Env.Of(launch,"LARP_AUDIO_DIAGNOSTICS")!="0"||Get(AudioDeliveryCapture.Choice)!="0")throw new Exception("Preset advanced or diagnostic default mismatch");
                    if(launch.Arguments.Contains("--stream-budget")||launch.Arguments.Contains("--card-budget")||!new[]{"LARP_NIGHTDRIVE_MIPS_READ_POOL","LARP_NIGHTDRIVE_MIPS_KEEP_REUSED"}.All(key=>Env.Of(launch,key)==(i==0?"1":null)))throw new Exception("Preset memory and streaming defaults changed");
                }
                if(Get("pipeline-scope")!=(i==0?"slow":"known")||Env.Of(plan,AsyncResidencySwitch)!=(i==0?"1":"0")||Env.Of(preparation,AsyncResidencySwitch)!=Env.Of(plan,AsyncResidencySwitch)||Env.Of(plan,"LARP_DSTORAGE_STAGING_MB")!=(i==0?"384":null))throw new Exception("Preset preparation or streaming default mismatch");
                if(i==0&&(Env.Of(plan,"LARP_HDR")!="1"||Env.Of(plan,"LARP_DISPLAY_MODE")!="borderless"||Env.Of(plan,"LARP_TEXTURE_DETAIL")!="full"||Env.Of(plan,"LARP_BYTE_VIEWS")!="0"||Env.Of(plan,"LARP_CONTROLS")!="pad"||Env.Of(plan,"LARP_PROMPTS")!="xbox"||Path.GetFileName(Env.Of(preparation,"LARP_NIGHTDRIVE_PIPELINE_LIST"))!="slow-pipelines.bin"))throw new Exception("Quality Expert, display, input or recipe defaults did not reach the runtime");
            }
            Defaults(false); Set("LARP_UPSCALER","off");Set(PlayPipelineQueue,"on-demand");Set("pipeline-scope","known");
            var stock=Plan(false);
            if(Env.Of(stock, "LARP_SKIP_BINK")!="0"||Env.Of(Plan(true), "LARP_SKIP_BINK")!="0")throw new Exception("Video playback must be on by default");
            ApplySettings(XElement.Parse("<profile><setting key='LARP_SKIP_BINK'>1</setting></profile>"));
            if(Env.Of(Plan(false), "LARP_SKIP_BINK")!="1")throw new Exception("Saved video preference was not respected");
            Set("LARP_SKIP_BINK","0");
            if(Env.Of(stock, "LARP_PERF_OVERLAY")!="mini"||Env.Of(stock, "LARP_FRAME_RATE")!="120"||Env.Of(stock, "LARP_NIGHTDRIVE_DISABLE_DXR")!=null)throw new Exception("Display controls did not start at the expected defaults");
            Set("LARP_FRAME_RATE","1000");Set("LARP_PERF_OVERLAY","off");Set("LARP_NIGHTDRIVE_DISABLE_DXR","1");
            if(numericChoices.Count!=4||numericChoices.Keys.Any(k=>choices[k].IsEditable||Get(k)!=(k=="LARP_DSTORAGE_STAGING_MB"?"384":"")||stock.Arguments.Contains(k)||Env.Of(stock, k)!=(k=="LARP_DSTORAGE_STAGING_MB"?"384":null)))throw new Exception("Memory controls did not start at the expected defaults");
            Set("--stream-budget","3000");Set("--card-budget","8192");Set("LARP_DSTORAGE_WORKERS","64");Set("LARP_DSTORAGE_STAGING_MB","128");
            Set("LARP_TEXTURE_DETAIL","1");Set("LARP_BYTE_VIEWS","0");
            Set(AsyncResidencySwitch,"0");
            if(Env.Of(Plan(false),AsyncResidencySwitch)!="0"||Env.Of(Plan(true),AsyncResidencySwitch)!="0")throw new Exception("Async residency override did not reach the runtime");
            var play=Plan(false);var warm=Plan(true);
            if(Env.Of(play,ListOnlySwitch)!="1"||Env.Of(warm,ListOnlySwitch)!="1"||Env.Of(play,EarlyPlaySwitch)!=null)throw new Exception("List-only default changed");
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
            if(!FirstRun()||Env.Of(play, "LARP_TEXTURE_DETAIL")!="1"||Env.Of(warm, "LARP_BYTE_VIEWS")!="0"||Env.Of(play, "LARP_CONTROLS_INI")!=Path.Combine(Session(),"controls.ini"))throw new Exception("First-run, Expert or bindings plan mismatch");
            if(Get("LARP_RESOLUTION")!="1440p" || Env.Of(play, "VICTORY_WATER_LIGHT")!=null || Env.Of(play, "LARP_PRELOAD")!=null || Env.Of(warm, "LARP_PRELOAD")!="1" || Env.Of(play, "LARP_UPSCALER_SCALE")!=null || !play.Arguments.Contains("--console series-x --execute --stream-budget 3000"))throw new Exception("Quality launch plan mismatch");
            foreach(string k in play.EnvironmentVariables.Keys)if(k.StartsWith("LARP_")&&Env.Of(play, k)!=Env.Of(warm, k))throw new Exception("Prepare and Play diverge: "+k);
            if(play.Arguments!=warm.Arguments||!play.Arguments.Contains("--card-budget 8192")||Env.Of(play, "LARP_DSTORAGE_WORKERS")!="64"||Env.Of(play, "LARP_DSTORAGE_STAGING_MB")!="128")throw new Exception("Memory choices did not reach the runtime");
            string testCatalog=Env.Of(play, "LARP_PIPELINE_CACHE_DIR");
            string testSlow=Path.Combine(testCatalog,"slow-pipelines.bin");
            const string pipelineList="LARP_NIGHTDRIVE_PIPELINE_LIST";
            const string done="pipelines: preload done, leaving made=7 blobs_not_written=0";
            const string complete="pipelines: those of the title's creations in earlier runs are queued without_a_stored_shader=0";
            if(!PipelinePreparationComplete(new[]{complete,done})||PipelinePreparationComplete(new[]{done})||
               PipelinePreparationComplete(new[]{"SAFE MODE: crash-recovery overrides for this run only",complete,done})||
               PipelinePreparationComplete(new[]{complete.Replace("shader=0","shader=2"),done}))throw new Exception("Pipeline preparation accepted an incomplete or Safe Mode run");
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
            Set(PlayPipelineQueue,"early");
            var earlyPlay=Plan(false);
            if(Env.Of(earlyPlay,ListOnlySwitch)!="1"||Env.Of(earlyPlay,EarlyPlaySwitch)!="1"||Env.Of(earlyPlay,pipelineList)!=testAll||
               new[]{Plan(true),Plan(true,true),Plan(true,true,tmp)}.Any(p=>Env.Of(p,ListOnlySwitch)!="1"||Env.Of(p,EarlyPlaySwitch)!=null))throw new Exception("Early Play queue changed preparation or lost the prepared catalog");
            Set(PlayPipelineQueue,"on-demand");var defaultPlay=Plan(false);Set(PlayPipelineQueue,"early");
            if(earlyPlay.Arguments!=defaultPlay.Arguments||earlyPlay.WorkingDirectory!=defaultPlay.WorkingDirectory||
               earlyPlay.EnvironmentVariables.Keys.Cast<string>().Union(defaultPlay.EnvironmentVariables.Keys.Cast<string>())
                   .Any(k=>k!=EarlyPlaySwitch&&Env.Of(earlyPlay,k)!=Env.Of(defaultPlay,k)))throw new Exception("Early Play queue changed unrelated launch inputs");
            if(Env.Of(Plan(false),MipAheadBudgetSwitch)!=null)throw new Exception("Mip-worker budget did not default to the runtime value");
            Set(MipAheadBudgetSwitch,"128");
            if(Env.Of(Plan(false),MipAheadBudgetSwitch)!="128"||Env.Of(Plan(true),MipAheadBudgetSwitch)!="128"||Env.Of(Plan(false),pipelineList)!=testAll)
                throw new Exception("Mip-worker budget did not reach the runtime or invalidated the prepared catalog");
            File.AppendAllText(testAll,"changed");
            if(Env.Of(Plan(false), pipelineList)!=null)throw new Exception("Changed catalog accepted an old preparation record");
            var saved=new XElement("larp-profile",Settings());Defaults(false);ApplySettings(saved);
            if(Get(MipAheadBudgetSwitch)!="128")throw new Exception("Mip-worker budget did not round trip");
            if(Get(PlayPipelineQueue)!="early"||Env.Of(Plan(false),EarlyPlaySwitch)!="1"||Get("pipeline-scope")!="all"||Get("LARP_DISPLAY_MODE")!="borderless"||Get("LARP_FRAME_RATE")!="1000"||Get("LARP_PERF_OVERLAY")!="off"||Get("LARP_NIGHTDRIVE_DISABLE_DXR")!="1")throw new Exception("Custom profile did not round trip");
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
            Set("LARP_RESOLUTION","1080p");Set("LARP_REFLEX","boost");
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
            if(Get("LARP_RESOLUTION")!="1080p"||Get("LARP_REFLEX")!="boost")throw new Exception("A saved profile did not hold unapplied settings");
            TestPresetSelection(tmp);
        }finally { Directory.Delete(tmp,true); }
    }
    void TestPresetSelection(string tmp) {
        string cache=Path.Combine(tmp,"relocated-cache");
        var before=ProfileSnapshot();
        ApplySettings(new XElement("larp-profile",new XElement("setting",new XAttribute("key",CacheKey),cache)));
        ReportChange("Profile loaded",before);
        if(!status.Text.Contains("1 setting changed: Cache folder"))throw new Exception("Profile load did not report a cache-only change");
        Defaults(false);
        SaveProfile();
        for(int i=0;i<CustomPreset;i++) {
            preset.SelectedIndex=i;
            ApplyPreset();
            Defaults(i!=1); // Make the current controls different before reloading.
            LoadProfile();
            if(preset.SelectedIndex!=i||activePresetLabel.Text!="Active settings: "+PresetNames[i]||cacheFolder!=cache)
                throw new Exception("Reopening a preset lost its identity or cache location");
        }
        Set("LARP_REFLEX","off");
        preset.SelectedIndex=1;
        confirmDiscard=(what,detail)=>false;
        try {ApplyPreset();}finally {confirmDiscard=null;}
        if(preset.SelectedIndex!=2||Get("LARP_REFLEX")!="off"||Pending().Count!=1||cacheFolder!=cache)
            throw new Exception("Cancelling a preset switch did not restore the active preset and keep edits");
        SaveProfile();
        Defaults(false);LoadProfile();
        if(preset.SelectedIndex!=CustomPreset||activePresetLabel.Text!="Active settings: Custom"||Get("LARP_REFLEX")!="off")
            throw new Exception("Reopening custom settings falsely selected a built-in preset");
        Defaults(false);SaveProfile();
        if(preset.SelectedIndex!=0||cacheFolder!=cache||!cacheUsage.Text.Contains(CacheRoot(Session())))
            throw new Exception("Restoring Quality lost its identity or cache location");
    }
    static void TestRecovery(string tmp) {
        string bindings=Path.Combine(tmp,"controls.ini"),incoming=Path.Combine(tmp,"incoming.ini"),exported=Path.Combine(tmp,"exported.ini");
        File.WriteAllText(bindings,"profile = modern\n");File.WriteAllText(incoming,"profile = classic\n");
        ImportBindings(incoming,bindings);ExportBindings(bindings,exported);
        if(!SameFile(incoming,exported)||!SameFile(incoming,bindings)||File.ReadAllText(Directory.GetFiles(tmp,"controls-backup-*.ini").Single())!="profile = modern\n")throw new Exception("Binding import, export or backup failed");

        string data=Path.Combine(tmp,"source-data"),save=Path.Combine(data,"title","saves","slot");
        Directory.CreateDirectory(Path.GetDirectoryName(save));File.WriteAllText(save,"original");
        string session=Path.Combine(tmp,"save-session");Directory.CreateDirectory(session);CopySaveFiles(data,session);
        string copy=Path.Combine(session,"data","title","saves","slot");File.WriteAllText(copy,"progress");
        bool rejected=false;try{CopySaveFiles(data,session);}catch(IOException){rejected=true;}
        if(!rejected||File.ReadAllText(copy)!="progress"||File.ReadAllText(save)!="original")throw new Exception("Save copy did not preserve both histories");
    }
}
