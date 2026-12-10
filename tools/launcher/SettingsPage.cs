using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Reflection;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Xml.Linq;

// An unselected override never changes the cumulative runtime preset.
internal sealed class SettingsPage {
 sealed class Setting {
  internal string Group, Key, Title, Hint;
  internal string[] Values, Labels;
  internal ComboBox Control;
 }
 readonly List<Setting> settings=new List<Setting>();
 readonly Dictionary<string,StackPanel> groups=new Dictionary<string,StackPanel>();
 readonly Dictionary<string,TextBox> expert=new Dictionary<string,TextBox>();
 readonly StackPanel panel;
 internal event Action Changed;
 internal int CatalogCount {get;private set;}
 void Notify(){if(Changed!=null)Changed();}
 static TextBlock Label(string s){return new TextBlock{Text=s,TextWrapping=TextWrapping.Wrap};}
 internal SettingsPage(StackPanel host,StackPanel diagnostics){
  panel=host;
  Choice("Display & graphics","VICTORY_FRAME_INTERVAL_US","Frame rate limit","A stable cap can reduce uneven motion and power use. This does not increase base frame rate.","1000:Uncapped|8333:120 fps|16667:60 fps|33333:30 fps");
  Choice("Display & graphics","VICTORY_DLSS_PRESET","DLSS model","Applies when DLSS is on. Auto selects a model for the current upscaling mode.","default:Game default|auto:Automatic|e:E|f:F|j:J|k:K|m:M|l:L");
  Choice("Display & graphics","VICTORY_ADAPTER","Graphics adapter","Automatic uses the display's GPU when available. Choose a different adapter only if Victory selects the wrong card."," :Automatic",true);
  Choice("Display & graphics","VICTORY_UI_PCT","In-game interface scale","Override the size of Victory’s overlay and settings menu.","75:75%|100:100%|125:125%|150:150%|200:200%|250:250%");
  Toggle("Display & graphics","VICTORY_NATIVE_WIDE","Match ultrawide display","For Series X at 1440p with DLSS upscaling. Falls back to 2560 × 1440 if the wider scene does not fit; DLAA and native rendering may fall back.");
  Choice("Display & graphics","VICTORY_NATIVE_SIZE","Ultrawide output size","Select 3440 × 1440 directly if Windows display scaling prevents automatic detection. Requires a display that can show that size.","3440x1440:3440 × 1440");
  Choice("Lighting","VICTORY_AMBIENT","Indoor and shadow lighting","Estimates indirect light when ray tracing is off. Raise it if interiors are too dark.","0:Off|0.5:Low|0.8:Standard|1:Bright");
  Choice("Lighting","VICTORY_AMBIENT_AIR","Fog brightness limit","Lower values reduce glowing haze. Use the game setting to remove the override.","1:Low|1.5:Medium|2:High| :No limit");
  Choice("Lighting","VICTORY_SHADOW_LIFT","Shadow brightness","Brightens dark pixels without changing the HUD.","0:Off|0.03:10%|0.06:20%|0.09:30%|0.12:40%|0.15:50%|0.18:60%|0.21:70%|0.24:80%|0.27:90%|0.3:100%");
  Choice("Lighting","VICTORY_PROBE_NEUTRAL","Neutral fallback lighting","Use neutral light instead of a colour tint when indirect lighting has no probe data.","0:Off|0.3:On");
  Toggle("Lighting","VICTORY_AMBIENT_SPECULAR","Estimated reflections","Estimates reflections without ray tracing. Turn off if reflections show unusual colours.");
  Toggle("Lighting","VICTORY_WATER_LIGHT","Water lighting","Experimental depth-based lighting. Turn off if dark blocks appear underwater.");
  Choice("Lighting","VICTORY_LEAVE_OUT","Heat shimmer and decals","Leave both effects on unless troubleshooting visual smearing."," :Run both|731a39171b568298:Skip heat shimmer|02384a60fda6f2d0,731a39171b568298:Skip both");
  Choice("Memory & streaming","VICTORY_DSTORAGE_IO","File streaming backend","Batched DirectStorage is the cumulative build default. Use Windows I/O to isolate a storage issue; this does not enable archive texture backing.","windows-batch:Batched DirectStorage|windows:Native DirectStorage (no batching)|handles:Windows file I/O (per-worker handles)|one:Windows file I/O (one handle)|overlapped:Overlapped Windows I/O|direct:Direct Windows I/O");
  Toggle("Memory & streaming","VICTORY_CNF_TEXHEAP","Share GPU texture heaps","Packs eligible textures into shared video memory allocations. Turn this off if you see rendering problems.");
  Toggle("Memory & streaming","VICTORY_CNF_HEAP_FEED","Use a dedicated buffer upload queue","Moves eligible buffer copies to a separate GPU queue instead of sending them through the graphics queue.");
  Toggle("Memory & streaming","VICTORY_CNF_DSTORAGE_CACHE","Cache decoded textures on disk","Reuses previously decoded DirectStorage textures to reduce repeat CPU work. The cache can use up to 32 GiB of disk space by default.");
  Toggle("Memory & streaming","VICTORY_CNF_TEX_DISCARD","Reclaim reloadable texture memory","Releases eligible texture data from system memory after upload and reloads it from the original game files if needed. Skips file-backed pages and is unavailable with Alternative GPU memory or the other texture discard setting.");
  Choice("Memory & streaming","VICTORY_VRAM_BUDGET_MB","Video memory limit","Automatic follows Windows. A lower limit can leave room for other apps, but may delay textures."," :Automatic|4096:4 GiB|6144:6 GiB|8192:8 GiB|10240:10 GiB|12288:12 GiB|14336:14 GiB|16384:16 GiB");
  Toggle("Memory & streaming","VICTORY_SAMPLED_MARKS","Track textures used by shaders","Records which texture slots shaders sample. Changing this changes the shader cache key; prepare again after switching it.");
  Toggle("Memory & streaming","VICTORY_LEVELS_ON_DEMAND","Load texture levels on demand","Lets eligible textures map mip levels independently. Turn it off if texture detail updates unevenly.");
  Toggle("Memory & streaming","VICTORY_SMALL_WHEN_FULL","Use smaller textures when video memory is full","Allows a temporary low-detail copy instead of waiting for room.");
  Choice("Memory & streaming","VICTORY_CARD_WINDOWS_IDLE_MS","Release idle GPU buffer copies","Controls how soon idle buffer windows in video memory can be reclaimed. Lower values can increase reuploads.","1000:After 1 second|2000:After 2 seconds|5000:After 5 seconds",true);
  Choice("Memory & streaming","VICTORY_TEXTURE_STAGE_MS","Texture preparation time per pass","Sets the CPU time budget for a texture preparation pass. Longer passes can delay frames.","8:8 ms|16:16 ms|24:24 ms|32:32 ms",true);
  Choice("Memory & streaming","VICTORY_SOFT_VIEWS","Mapped memory handling","Logical mappings can avoid Windows mapping stalls at scene changes, at a system RAM cost.","copies:Page copies only|pool:Pool mappings only|1:Both|0:Use Windows views");
  Choice("Memory & streaming","VICTORY_TEXTURE_ROOM_PERCENT","Texture share of video memory","A higher share can reduce texture pop-in, but leaves less room for other GPU work. Quality uses 97%; Balanced uses 95%.","80:80%|86:86%|90:90%|95:95%|96:96%|97:97%");
  Choice("Memory & streaming","VICTORY_KEEP_SHOWN","Texture replacement","Keep the previous texture visible until its replacement is uploaded instead of showing a neutral placeholder. Revert if you see stale textures.","0:Use a placeholder|1:Keep on matching views|2:Keep until replacement is ready");
  Toggle("Memory & streaming","VICTORY_UPLOAD_AHEAD","Prepare texture uploads in advance","Upload eligible textures before a draw needs them to reduce delays.");
  Toggle("Memory & streaming","VICTORY_POOL_TRIM","Return unused upload memory","Give idle pooled memory back instead of retaining it for future uploads.");
  Toggle("Memory & streaming","VICTORY_GPU_DETILE","Rearrange textures on the GPU","Experimental. Moves supported texture layout conversion to the GPU; other layouts use the normal CPU path.");
  Choice("Memory & streaming","VICTORY_TITLE_MEMORY","Memory budget reported to the game","Experimental. The title-only estimate can miss allocations. It does not free RAM by itself."," :Process usage|own:Estimated game-owned usage");
  Toggle("Memory & streaming","VICTORY_TEXTURE_NO_WAIT","Show available texture detail","Reduce stalls by showing the levels that have arrived. Textures can look blurry while loading.");
  Toggle("Memory & streaming","VICTORY_POOL_SMALL","Pack small textures","Let small textures share video memory more efficiently. Keep the SandBar default unless testing a rendering issue.");
  Choice("Memory & streaming","VICTORY_PAINTED_EVERY","Dynamic texture refresh","Checks for updates to signs and screens. More frequent checks use more CPU time."," :Normal checking|4:Every four frames|1:Every frame");
  Toggle("Memory & streaming","VICTORY_WINDOW_ALIAS","Share overlapping buffer memory","Reuses an existing GPU buffer when it covers the requested data, avoiding duplicate copies.");
  Choice("Memory & streaming","VICTORY_WINDOW_STICKY_S","Keep frequently reused buffers longer","Keeps recently recreated buffers in memory longer to avoid copying them again. Longer retention can use more RAM.","0:Off|4:4 seconds|8:8 seconds|16:16 seconds");
  Toggle("Display & graphics","VICTORY_SANDBAR_SHADER_OPT","Shader optimisations","Reduces redundant work in some shaders. Changing this option may require graphics preparation again.");
  Toggle("Memory & streaming","VICTORY_VRAM_DISCARD_TEXTURES","Discard texture pages after upload","Off by default. Frees eligible system-memory texture pages after upload. File-backed pages are not eligible. Turn this off if textures disappear or streaming stalls.");
  Choice("Controls","VICTORY_CONTROLS","Input source","Choose automatic detection, keyboard and mouse, or a controller. DualSense native supports USB and Bluetooth."," :Automatic|keyboard:Keyboard and mouse|gamepad:Controller|dualsense:DualSense (native)");
  Toggle("Controls","VICTORY_MNK","Mouse and keyboard","Enable native mouse and keyboard support. Use F1 → Controls → Key bindings in game to edit bindings.");
  Toggle("Controls","VICTORY_MOUSE_CAPTURE","Capture mouse","Keep the pointer in the game while playing.");
  Toggle("Controls","VICTORY_IME_ENGLISH","English keyboard layout","Use an English layout in the game to avoid interference from input methods.");
  Toggle("Controls","VICTORY_VEHICLE_AUTO_CENTER","Center vehicle camera","Return the camera behind the vehicle as you drive.");
  Toggle("Controls","VICTORY_MENU_MOUSE","Use the mouse in menus","Allow the pointer to select menu items when mouse and keyboard is enabled.");
  Toggle("Controls","VICTORY_NATIVE_MOUSE","Native mouse aim","Use direct camera movement instead of emulating a controller stick.");
  Choice("Controls","VICTORY_MOUSE_SENS","Native aim sensitivity","Applies to native mouse aim. Start with the standard value; lower values make smaller movements.","0.00075:Low|0.0015:Standard|0.003:High");
  Choice("Controls","VICTORY_WHEEL_SENS","Map zoom sensitivity","Changes the amount of map zoom per wheel step.","0.004:Low|0.008:Standard|0.016:High");
  Choice("Controls","VICTORY_MAP_DRAG_SENS","Map drag sensitivity","Changes how far the map moves while dragging.","1:Low|2.5:Standard|5:High");
  Toggle("Controls","VICTORY_MOUSE_INVERT_Y","Invert vertical aim","Reverse vertical mouse movement.");
  Toggle("Controls","VICTORY_WHEEL_SCROLL_INVERT","Reverse map zoom","Reverse the scroll wheel direction in the map.");
  Toggle("Controls","VICTORY_MAP_DRAG_INVERT","Reverse map drag","Reverse dragging direction in the map.");
  Choice("Controls","VICTORY_MENU_PAD","Controller shortcut for Victory settings","Use the controller menu button or both stick clicks. The shortcut can overlap an in-game binding."," :Off|menu:Menu button|1:Both stick clicks");
  Toggle("Controls","VICTORY_GENERIC_PADS","Support generic controllers","Read generic USB and Bluetooth gamepads. Turn off if another input layer causes duplicate controller input.");
  Choice("Controls","VICTORY_DUALSENSE","DualSense detection","Automatic avoids duplicating an XInput device. Force detection only if your controller is not found."," :Automatic|0:Off|1:Allow alongside XInput");
  Choice("Audio","VICTORY_XMA_PRIORITY","Audio decoder priority","Leave at the recommended setting unless troubleshooting audio dropouts. Set volume and output device in the game or Windows.","-2:Lowest|-1:Below normal|0:Normal|1:Above normal|2:Highest");
  Toggle("Overlays","VICTORY_FPS_LINE","Frame rate display","Show frame rate during play.");
  Toggle("Overlays","VICTORY_ADVISOR","Performance advisor","Show whether graphics, CPU work, or pending pipelines are limiting frame rate. F2 toggles it in game.");
  Toggle("Overlays","VICTORY_PANEL","Performance panel","Show the detailed overlay. F3 toggles it in game.");
  Choice("Overlays","VICTORY_PANEL_SEE","Panel transparency","Changes the background only. Text stays opaque.","0:Solid|25:25%|50:50%|75:75%");
  string[] rows={"FPS:Frame times","GAME:Console and build","PICTURE:Rendering settings","GPU:GPU work and draw calls","MEMORY:Game RAM and video memory","CPU:CPU use and free RAM","SPECS:Hardware details","GRAPHS:History graphs","COST:Overlay cost"};
  foreach(string row in rows){var pair=row.Split(':');Choice("Overlays","VICTORY_PANEL_"+pair[0],pair[1],"Show or hide this information in the performance panel.","1:Show|0:Hide");}
  Toggle("Frame generation","VICTORY_MOVIE_GATE","Pause generated frames during videos","Leave at default unless video playback looks wrong. Some scenes run a movie continuously, which may keep generation paused.");
  Choice("Frame generation","VICTORY_FSR_FRAMEGEN","Frame generation backend","FSR 3 uses the Play page’s 2× setting and requires DLSS upscaling (not DLAA) and AMD’s signed SDK. FSR 4 is experimental and uses the PC FidelityFX path.","0:NVIDIA DLSS|1:AMD FSR 3|4:AMD FSR 4 (experimental)");
  Choice("Frame generation","VICTORY_FIDELITYFX_DIR","AMD SDK folder","Folder containing AMD’s signed FidelityFX libraries. This launcher includes NVIDIA DLSS, not the optional AMD SDK."," :Runtime’s FidelityFX folder",true);
  Toggle("Compatibility","VICTORY_EARLY_DEPTH","Early depth testing","Skip work for hidden pixels. Leave on unless troubleshooting rendering.");
  Toggle("Compatibility","VICTORY_WC_NO_BACK","Keep large shader writes on the GPU","Avoid copying large buffers back each frame. Turn off only to isolate missing effects or geometry.");
  Choice("Compatibility","VICTORY_INPLACE_VIEW","Read game memory directly","Experimental. Allows some resources to read game memory rather than use a copy.","0:Off (use copies)|1:Mapped regions|2:Mapped regions and buffers");
  Choice("Compatibility","VICTORY_RELAY","Submission relay","Higher stages reduce CPU work. Try a lower stage if geometry breaks.","0:Off|1:Stage 1|2:Stage 2");
  Choice("Compatibility","VICTORY_CARD_STEPS","GPU submission steps","Higher stages reduce CPU waits. Use the default unless testing a visual issue.","0:Off|1:Stage 1|2:Stage 2");
  Choice("Compatibility","VICTORY_INDIRECT_BATCH","Indirect draw batching","Larger batches reduce CPU work. Try a lower stage if geometry goes missing.","0:Off|1:Stage 1|2:Stage 2|3:Stage 3");
  Choice("Compatibility","VICTORY_CARD_BUFFERS_MIN_KB","GPU buffer comparison threshold","A lower threshold moves more comparisons to the GPU and can use more video memory.","64:64 KiB|1024:1 MiB");
  Choice("Compatibility","VICTORY_JOIN_PARTS","Join graphics submissions","Joining work reduces CPU overhead. Try individual parts if video playback repeats frames.","1:Individual parts|8:Join up to eight");
  Toggle("Compatibility","VICTORY_PLACED_FILLS","Read constants after GPU copies","Experimental. Avoids a CPU wait for some constant data.");
  Toggle("Compatibility","VICTORY_NARROW_BARRIERS","Narrow GPU barriers","Experimental. Orders only the GPU ranges needed. Revert if the picture breaks.");
  Toggle("Compatibility","VICTORY_PORT_CONSTANTS","Place the constants heap directly","Experimental. Uses the title's constants heap directly where supported.");
  Toggle("Compatibility","VICTORY_CNF_SHARED_ALLOCATORS","Reuse graphics command memory","Shares memory between graphics command lists and resets completed lists in the background to reduce CPU work.");
  Toggle("Compatibility","VICTORY_THIN","Threaded command recording","Usually faster. Frame generation needs this or asynchronous submission.");
  Toggle("Compatibility","VICTORY_ASYNC_SUBMIT","Asynchronous submission","For testing frame generation with threaded recording off.");
  Choice("Compatibility","VICTORY_LOG","Log detail","Quiet keeps logs brief. Session details includes texture and memory activity.","warning:Quiet|warn:Warnings and errors|info:Session details|error:Errors only");
  BuildCatalog(diagnostics);
 }
 internal void AddMemoryControl(UIElement control){groups["Memory & streaming"].Children.Add(control);}
 void Toggle(string group,string key,string title,string hint){Choice(group,key,title,hint,"1:On|0:Off");}
 void Choice(string group,string key,string title,string hint,string options,bool editable=false){
  StackPanel stack;
  if(!groups.TryGetValue(group,out stack)){
   stack=new StackPanel{Margin=new Thickness(0,4,0,12)};
   groups.Add(group,stack);
   panel.Children.Add(new Expander{Header=group,Content=stack,Margin=new Thickness(0,2,0,8),IsExpanded=group=="Display & graphics"});
  }
  var pairs=options.Split('|').Select(x=>x.Split(new[]{':'},2)).ToArray();
  var combo=new ComboBox{IsEditable=editable,IsTextSearchEnabled=!editable,ToolTip=hint};
  AutomationProperties.SetName(combo,title);
  combo.Items.Add("Use recommended setting");
  foreach(var p in pairs)combo.Items.Add(p[1]);
  combo.SelectedIndex=0;
  combo.SelectionChanged+=(s,e)=>Notify();
  if(editable)combo.AddHandler(TextBox.TextChangedEvent,new TextChangedEventHandler((s,e)=>Notify()));
  var heading=Label(title);heading.FontWeight=FontWeights.SemiBold;stack.Children.Add(heading);
  var explanation=Label(hint);explanation.Margin=new Thickness(0,2,0,2);stack.Children.Add(explanation);
  stack.Children.Add(combo);
  settings.Add(new Setting{Group=group,Key=key,Title=title,Hint=hint,Values=pairs.Select(x=>x[0].Trim()).ToArray(),Labels=pairs.Select(x=>x[1]).ToArray(),Control=combo});
 }
 string Value(Setting row){
  var c=row.Control;
  if(c.IsEditable && c.SelectedIndex<0)return String.IsNullOrWhiteSpace(c.Text)?null:c.Text.Trim();
  return c.SelectedIndex>0?row.Values[c.SelectedIndex-1]:null;
 }
 void Select(Setting row,string value){
  int i=Array.IndexOf(row.Values,value);
  if(i>=0)row.Control.SelectedIndex=i+1;
  else if(row.Control.IsEditable){row.Control.SelectedIndex=-1;row.Control.Text=value;}
 }
 internal void Load(XElement root){
  var options=root.Element("settings");if(options==null)return;
  foreach(var xml in options.Elements("setting")){
   string key=(string)xml.Attribute("key");
   var row=settings.FirstOrDefault(x=>x.Key==key);
   if(row!=null)Select(row,xml.Value);
   else if(IsEditable(key)){var box=Expert(key);box.Text=xml.Value;box.Tag=true;}
  }
 }
 internal XElement Save(){return new XElement("settings",Overrides().Select(x=>new XElement("setting",new XAttribute("key",x.Key),x.Value)));}
 IEnumerable<KeyValuePair<string,string>> Overrides(){
  foreach(var row in settings){string value=Value(row);if(value!=null)yield return new KeyValuePair<string,string>(row.Key,value);}
  foreach(var entry in expert)if(entry.Value.Tag is bool && (bool)entry.Value.Tag)yield return new KeyValuePair<string,string>(entry.Key,entry.Value.Text);
 }
 internal void Apply(Engine engine){foreach(var o in Overrides())engine.Env[o.Key]=o.Value;}
 internal void Set(string key,string value){var row=settings.Single(x=>x.Key==key);if(value==null)row.Control.SelectedIndex=0;else Select(row,value);}
 internal void Reset(){foreach(var row in settings)row.Control.SelectedIndex=0;foreach(var box in expert.Values){box.Text="";box.Tag=false;}Notify();}
 internal static bool IsRetiredExperiment(string key){return new[]{"VICTORY_PR72_HOOKED_SAFECOPY","VICTORY_PR73_ARENA_SCATTER","VICTORY_SEND_ONEPASS","VICTORY_PR74_PLACED_ACCOUNTING","VICTORY_BCPACK_FAST","VICTORY_PR51_FAST_SLOTS","VICTORY_SWEEP_AHEAD","VICTORY_DSTORAGE_CHARGE_INTERMEDIATE","VICTORY_STREAM_TEXTURE_ALIASES","VICTORY_QUEUE_FAST_DRAIN","VICTORY_WATER_TILE_ALLOC","VICTORY_WATER_LDS_INIT","VICTORY_RESET_TEMPORAL_HISTORY","VICTORY_HWRT_RECLAIM_BLAS_HEAPS","VICTORY_GROUP_BUFFER_COPIES"}.Contains(key,StringComparer.OrdinalIgnoreCase);}
 static bool IsEditable(string key){return key!=null&&!IsRetiredExperiment(key)&&!new[]{"VICTORY_REFRESH_BATCH","VICTORY_REMAP_LONG_HISTORY","VICTORY_HOME","VICTORY_CONFIG","VICTORY_DATA_DIR","VICTORY_CACHE_DIR","VICTORY_GAME_DIR","VICTORY_PHYSICAL_PAGES_DIR","VICTORY_SHADER_WORKER_GRANT","VICTORY_EXPLICIT_PROFILE"}.Contains(key);}
 TextBox Expert(string key){
  TextBox box;
  if(!expert.TryGetValue(key,out box)){
   box=new TextBox{Tag=false};AutomationProperties.SetName(box,key+" override");
   box.TextChanged+=(s,e)=>{box.Tag=true;Notify();};expert.Add(key,box);
  }
  return box;
 }
 void BuildCatalog(StackPanel scope){
  var search=new TextBox{Margin=new Thickness(0,8,0,4)};
  AutomationProperties.SetName(search,"Filter expert settings");scope.Children.Add(search);
  var picker=new ComboBox{IsTextSearchEnabled=true};
  AutomationProperties.SetName(picker,"Select expert setting");scope.Children.Add(picker);
  var detail=new StackPanel();scope.Children.Add(detail);
  var entries=new SortedDictionary<string,string[]>();
  using(var stream=Assembly.GetExecutingAssembly().GetManifestResourceStream("settings.tsv"))
  using(var reader=new StreamReader(stream)){
   string line;while((line=reader.ReadLine())!=null){var a=line.Split(new[]{'\t'},3);if(a.Length==3)entries[a[0]]=a;}
  }
  var defaults=File.ReadAllLines(Path.Combine(Engine.Root,"defaults.ini"));
  foreach(string line in defaults){int n=line.IndexOf('=');if(n>0&&line.StartsWith("VICTORY_")&&!entries.ContainsKey(line.Substring(0,n)))entries.Add(line.Substring(0,n),new[]{line.Substring(0,n),"Launcher preset",""});}
  CatalogCount=entries.Count;
  var sections=new ComboBox{ItemsSource=new[]{"All areas","Graphics","Storage & game memory","Input & compatibility","Startup & tools"},SelectedIndex=0};
  AutomationProperties.SetName(sections,"Expert settings area");scope.Children.Insert(0,sections);
  picker.ItemsSource=entries.Keys.ToArray();
  scope.Children.Insert(0,Label(entries.Count+" source entries. Filter by name or description, then choose an entry. Some apply only to specific commands, hardware or diagnostic builds."));
  Action filter=()=>{
   var text=search.Text.Trim();
   var view=System.Windows.Data.CollectionViewSource.GetDefaultView(picker.ItemsSource);
   view.Filter=o=>{
    var a=entries[(string)o];var path=a[1];
    int area=path.Contains("/victory-gpu/")||path.Contains("/victory-shader/")?1:
     path.Contains("/dstorage")||path.Contains("/xmem")?2:path.Contains("/victory-hle/")||path.Contains("/victory-loader/")?3:4;
    return (sections.SelectedIndex==0||sections.SelectedIndex==area)&&a.Any(part=>part.IndexOf(text,StringComparison.OrdinalIgnoreCase)>=0);
   };
  };
  search.TextChanged+=(s,e)=>filter();sections.SelectionChanged+=(s,e)=>filter();
  picker.SelectionChanged+=(s,e)=>{
   detail.Children.Clear();var key=picker.SelectedItem as string;if(key==null)return;
   var row=settings.FirstOrDefault(x=>x.Key==key);
   var a=entries[key];string value=defaults.LastOrDefault(x=>x.StartsWith(key+"=",StringComparison.Ordinal));
   detail.Children.Add(Label(value==null?"Not explicitly set in the launcher preset.":"Launcher preset: "+value.Substring(key.Length+1)));
   if(row!=null){detail.Children.Add(Label("Set this under "+row.Group+" → "+row.Title+". "+row.Hint));return;}
   if(!IsEditable(key)){detail.Children.Add(Label("Managed by the launcher. Editing this could redirect prepared data or interfere with setup."));return;}
   detail.Children.Add(Label(a[2].Length==0?"Internal setting. Accepted values and behavior depend on the runtime; leave at default unless troubleshooting with documentation.":a[2]));
   detail.Children.Add(Label("Source: "+a[1]));
   var box=Expert(key);var enable=new CheckBox{Content="Use a custom value",IsChecked=box.Tag is bool&&(bool)box.Tag,Margin=new Thickness(0,8,0,6)};
   box.IsEnabled=enable.IsChecked==true;
   enable.Checked+=(sender,args)=>{box.IsEnabled=true;box.Tag=true;Notify();};
   enable.Unchecked+=(sender,args)=>{box.IsEnabled=false;box.Tag=false;Notify();};
   detail.Children.Add(enable);detail.Children.Add(box);
  };
 }
}
