using System;
using System.IO;
using System.Linq;
using System.Text;
using System.Collections.Generic;
using System.Collections.Concurrent;
using System.Diagnostics;
using System.Reflection;
using System.Threading;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Markup;
using System.Windows.Media;
using System.Windows.Threading;
using System.Xml.Linq;
using Forms=System.Windows.Forms;

internal sealed class Launcher {
 internal readonly Window View;
 static readonly string Data=Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),"Victory Launcher");
 internal static string BuildRevision(){
  using(var stream=Assembly.GetExecutingAssembly().GetManifestResourceStream("build-revision.txt"))
  using(var text=new StreamReader(stream))return text.ReadToEnd().Trim();
 }
 readonly string settings; readonly SettingsPage options; bool busy, queueReady, loading=true; string activityHome; string nvmeFolder; bool nvmeDecided; int page, previewVersion;
 T Get<T>(string name) where T:FrameworkElement {return (T)View.FindName(name);}
 TextBox Field(string n){return Get<TextBox>(n);} ComboBox Choice(string n){return Get<ComboBox>(n);} Button Button(string n){return Get<Button>(n);} bool Checked(string n){return Get<CheckBox>(n).IsChecked==true;}
 void State(string s){Get<TextBlock>("Status").Text=s;}
 void Click(string name,Action handler){Button(name).Click+=(s,e)=>{try{handler();}catch(Exception ex){State(ex.GetBaseException().Message);}};}
 static readonly string[][] values={new[]{"series-x","series-s"},new[]{"1440p","1080p to 1440p","Title default"},new[]{"quality","balanced","performance","ultraperformance","dlaa","off"},new[]{"Off","2x","3x","4x","5x","6x"},new[]{"default","gamepad","keys"},new[]{"off","software","dxr"}};
 static readonly string[] names={"Console","Resolution","Dlss","Fg","Prompts","Rays"}, keys={"console","res","dlss","fg","prompts","rayMode"};
 string Value(int i){return values[i][Choice(names[i]).SelectedIndex];}
 internal Launcher(string settingsFile){settings=settingsFile;using(var stream=Assembly.GetExecutingAssembly().GetManifestResourceStream("Shell.xaml"))View=(Window)XamlReader.Load(stream);
 Choice("RuntimeProfile").ItemsSource=new[]{"My own settings", "SandBar defaults"};Choice("RuntimeProfile").SelectedIndex=0;Choice("RuntimeProfile").SelectionChanged+=(s,e)=>ConfigurationChanged();
 var area=SystemParameters.WorkArea;View.Width=Math.Min(1000,area.Width);View.Height=Math.Min(740,area.Height);View.MinWidth=Math.Min(520,area.Width);View.MinHeight=Math.Min(350,area.Height);
 Choice("Console").ItemsSource=new[]{"Series X","Series S"}; Choice("Resolution").ItemsSource=new[]{"1440p","1080p to 1440p","4K (game default)"};Choice("Dlss").ItemsSource=new[]{"Quality","Balanced","Performance","Ultra performance","DLAA","Off"};Choice("Fg").ItemsSource=new[]{"Off","2×","3×","4×","5×","6×"};Choice("Prompts").ItemsSource=new[]{"Victory default","Xbox buttons","Keyboard keys"};Choice("Rays").ItemsSource=new[]{"Off","Software (console builder)","Hardware DXR 1.1 (experimental)"};foreach(var name in names)Choice(name).SelectedIndex=0;
 Get<CheckBox>("Borderless").IsChecked=true;
 Get<TextBlock>("BuildRevision").Text=BuildRevision();
 options=new SettingsPage(Get<StackPanel>("SettingsGroups"),Get<StackPanel>("ExpertCatalog"));
 var sparseOptions=Get<StackPanel>("SparseMemoryOptions");
 ((Panel)sparseOptions.Parent).Children.Remove(sparseOptions);options.AddMemoryControl(sparseOptions);
 Get<CheckBox>("NvmePages").Click+=(s,e)=>{nvmeDecided=true;Save();ConfigurationChanged();};
 Click("BrowseNvme",BrowseSparseFolder);
 Click("ResetNvmeFolder",()=>{nvmeFolder=null;nvmeDecided=true;Save();ConfigurationChanged();});
 Field("Game").LostKeyboardFocus+=(s,e)=>ConsiderSparseStorage(SparseStorage.TryDefault);
 options.Changed+=ConfigurationChanged;
 foreach(var name in names)Choice(name).SelectionChanged+=(s,e)=>ConfigurationChanged();
 Field("Extra").TextChanged+=(s,e)=>ConfigurationChanged();
 Click("NextStep",()=>{if(!GameLocation.Valid(Field("Game").Text.Trim())){Browse("Game");return;}if(Returning()||HasShaders())Start("play");else Start("prepare");});
 // The second hero button is whatever the first one is not: on a fresh folder it skips
 // straight to Play, and for anyone with prepared files it opens Prepare instead.
 Click("HeroSecondary",()=>{if(!GameLocation.Valid(Field("Game").Text.Trim())||Returning()||HasShaders())Navigate(1);else Start("play");});
 Click("ResetSettings",ResetSettings);
 Choice("QuickPreset").ItemsSource=new[]{"Quality — Series X, 1440p (default)", "Balanced — Series X, 1440p", "Lower memory — Series S", "Quality — Alternative GPU memory"};
 Choice("QuickPreset").SelectedIndex=0;
 Click("ApplyPreset",ApplyPreset);
 if(!File.Exists(settings)) RestoreQuality();
 Get<CheckBox>("ExactWave64").Click+=(s,e)=>{queueReady=false;Refresh();if(page==1)InspectQueue();};
 for(int i=0;i<4;i++){int index=i;Click("Nav"+i,()=>Navigate(index));}Navigate(0);
 Choice("Console").SelectionChanged+=(s,e)=>Choice("Resolution").IsEnabled=Choice("Console").SelectedIndex==0;
 Field("Game").TextChanged+=(s,e)=>{queueReady=false;Refresh();if(page==1)InspectQueue();};Click("BrowseGame",()=>Browse("Game"));Click("PickPrepGame",()=>Browse("Game"));Click("BrowseSource",()=>Browse("Sources"));Click("Launch",()=>Start("play"));Click("Shaders",()=>Start("shaders"));Click("ReShaders",()=>Start("re-shaders"));Get<CheckBox>("AllKnown").Click+=(s,e)=>InspectQueue();Get<CheckBox>("IncludeCompute").Click+=(s,e)=>InspectQueue();Click("QueueRefresh",()=>InspectQueue());Click("ShareRecipes",()=>PortableRecipes(false));Click("LoadRecipePack",()=>PortableRecipes(true));Click("BackupRecipes",()=>ArchiveRecipes(false));Click("RestoreRecipes",()=>ArchiveRecipes(true));Click("Pipelines",()=>Start("pipelines"));Click("RePipelines",()=>Start("re-pipelines"));Click("SaveBtn",()=>{Save();State("Settings saved");});Click("Logs",OpenLogs);Click("Defaults",()=>Process.Start("notepad.exe",Engine.Quote(Path.Combine(Engine.Root,"defaults.ini"))));Load();loading=false;Refresh();State(GameLocation.Valid(Field("Game").Text.Trim())?"Ready to play":"Choose your game folder");View.Closing+=(s,e)=>{if(busy){e.Cancel=true;State("Close the game or wait for preparation to finish.");}else Save();};}
 internal void Navigate(int index, bool inspectQueue=true){page=index;for(int i=0;i<4;i++){Get<StackPanel>("Page"+i).Visibility=i==index?Visibility.Visible:Visibility.Collapsed;var nav=Button("Nav"+i);nav.Tag=i==index?"on":null;nav.Background=i==index?new SolidColorBrush(Color.FromRgb(18,42,50)):Brushes.Transparent;}Get<ScrollViewer>("Viewport").ScrollToTop();if(index==1 && inspectQueue)InspectQueue();}
 void Browse(string name){var box=Field(name);using(var d=new Forms.FolderBrowserDialog{SelectedPath=box.Text,ShowNewFolderButton=false,Description=name=="Game"?"Select the folder containing game_scarlett_master.exe":"Select a folder of extracted game files"})if(d.ShowDialog()==Forms.DialogResult.OK){box.Text=d.SelectedPath;if(name=="Game"&&GameLocation.Valid(box.Text)){State("Game folder connected");ConsiderSparseStorage(SparseStorage.TryDefault);}}}
 internal void ConsiderSparseStorage(Func<string,string> detect){
  string game=Field("Game").Text.Trim();
  if(loading||busy||nvmeDecided||!GameLocation.Valid(game))return;
  nvmeFolder=detect(game);nvmeDecided=true;
  Get<CheckBox>("NvmePages").IsChecked=nvmeFolder!=null;
  Save();ConfigurationChanged();
  if(nvmeFolder!=null)State("Sparse memory backing is on. You can turn it off in Memory & streaming.");
 }
 void BrowseSparseFolder(){
  using(var picker=new Forms.FolderBrowserDialog{SelectedPath=nvmeFolder??Engine.Root,ShowNewFolderButton=true,Description="Choose a folder on a fast drive, outside the game installation."}){
   if(picker.ShowDialog()!=Forms.DialogResult.OK)return;
   string game=Field("Game").Text.Trim();
   if(!GameLocation.Valid(game))throw new IOException("Find your game before choosing a sparse memory folder.");
   SparseStorage.Validate(picker.SelectedPath,game);
   nvmeFolder=picker.SelectedPath;nvmeDecided=true;Save();ConfigurationChanged();
  }
 }
 void Refresh(){string path=Field("Game").Text.Trim();bool ok=GameLocation.Valid(path); Get<TextBlock>("FolderState").Text=ok?"Game found — Victory will read this folder, never change it.":path.Length==0?"Point Victory at the folder that contains game_scarlett_master.exe.":"No game_scarlett_master.exe in that folder. Pick the installation folder itself.";Get<TextBlock>("FolderState").Foreground=ok?new SolidColorBrush(Color.FromRgb(63,203,184)):new SolidColorBrush(Color.FromRgb(255,163,138));var shared=ok?Path.Combine(SharedGameData.Root(Data,GameLocation.Key(path)),"data"):null;Get<TextBlock>("SharedState").Text=!ok?"":Directory.Exists(shared)?"Shared saves in use — nothing to import.":"Your shared save folder is created the first time you play.";Get<TextBlock>("SharedState").ToolTip=shared;Get<TextBlock>("PrepGameState").Text=ok?path:"Choose your game folder above to enable preparation.";foreach(var n in new[]{"Launch","Shaders","ReShaders","Pipelines","RePipelines"})Button(n).IsEnabled=ok&&!busy;
 bool cached=ok&&HasShaders();
 bool returning=Returning();
 Get<FrameworkElement>("SetupJourney").Visibility=returning?Visibility.Collapsed:Visibility.Visible;
 Get<TextBlock>("RailGame").Text=!ok?"Not connected yet":Path.GetFileName(path.TrimEnd(Path.DirectorySeparatorChar,'/'));
 Get<TextBlock>("RailGame").ToolTip=ok?path:null;
 Get<TextBlock>("HeroKicker").Text=!ok?"FIRST RUN":returning?"BACK AGAIN":"ALMOST THERE";
 Get<TextBlock>("WelcomeTitle").Text=!ok?"Let’s get you on the road":returning?"Ready to play":"Game found. Ready when you are.";
 Get<TextBlock>("WelcomeHint").Text=!ok?"Show Victory where your game is installed. You only have to do this once.":returning?"Pick up where you left off, or get the graphics ready for a smoother start.":cached?"Play now, or check Smoother play if you changed your graphics settings.":"First play needs a one-time download of graphics and storage components. You can also get the graphics ready now for a smoother opening.";
 Mark(ok,"StepRing1","SetupMark1");
 Mark(cached,"StepRing2","SetupMark2");
 Get<TextBlock>("SetupLocation").Text=ok?"Game folder connected":"Game folder";
 Get<TextBlock>("SetupLocationHint").Text=ok?path:"Pick the folder with game_scarlett_master.exe inside.";
 Get<TextBlock>("SetupCache").Text=cached?"Graphics ready":"A smoother start";
 Get<TextBlock>("SetupCacheHint").Text=cached?"Set up for this game. Check again after changing graphics options.":"The first Play or Reduce stutter gets the required components. An internet connection is needed once.";
 Button("NextStep").Content=!ok?"Find my game…":returning||cached?"Play now":"Cut down on stutter";
 Button("HeroSecondary").Content=!ok?"Why set up graphics?":returning||cached?"Make it smoother":"Play without waiting";
 Button("HeroSecondary").IsEnabled=!busy;
 Button("NextStep").IsEnabled=!busy;
 var storage=Get<TextBlock>("NvmeLocation");storage.Text=nvmeFolder??"Launcher drive";storage.ToolTip=nvmeFolder??Engine.Root;
 bool stock=IsStock;Choice("RuntimeProfile").IsEnabled=!busy;Get<FrameworkElement>("CustomPlayOptions").IsEnabled=!stock&&!busy;Get<FrameworkElement>("CustomRuntimeSettings").IsEnabled=!stock&&!busy;
 Button("BrowseGame").IsEnabled=Button("PickPrepGame").IsEnabled=Button("ResetSettings").IsEnabled=!busy;Button("Pipelines").IsEnabled=Button("RePipelines").IsEnabled=ok&&!busy&&queueReady;Button("QueueRefresh").IsEnabled=Button("RestoreRecipes").IsEnabled=ok&&!busy;Button("BackupRecipes").IsEnabled=ok&&!busy&&RecipeArchive.HasCatalog(Path.Combine(SessionHome(path),"cache","pipelines"));Button("ShareRecipes").IsEnabled=Button("BackupRecipes").IsEnabled;
 Button("LoadRecipePack").IsEnabled=ok&&!busy&&!File.Exists(Path.Combine(SessionHome(path),"cache","pipelines","known-pipelines.bin"))&&!File.Exists(Path.Combine(SessionHome(path),"cache","pipelines","known-shaders.bin"));
 Get<CheckBox>("IncludeCompute").IsEnabled=Get<CheckBox>("AllKnown").IsEnabled=!busy;}
 void ConfigurationChanged(){if(loading)return;++previewVersion;queueReady=false;if(page==1&&!busy)Get<TextBlock>("QueueStatus").Text="Settings changed. Check again to update this.";Refresh();}
 bool IsStock {get{return Choice("RuntimeProfile").SelectedIndex==1;}}
 const string ExperimentSession="nightdrive-preview6-upstream-tests";
 const string StockExperimentSession="nightdrive-preview6-upstream-tests-stock";
 string SessionHome(string game){return Path.Combine(Data,"sessions",IsStock?StockExperimentSession:ExperimentSession,GameLocation.Key(game));}
 static string SeedRecipes(Engine e){string key=Path.GetFileName(e.Home);return RecipeCarry.SeedFrom(Path.Combine(Data,"sessions",e.Stock?"nightdrive-sandbar-isolated-stock":"nightdrive-sandbar-isolated",key),e.Home)??RecipeCarry.SeedFrom(Path.Combine(Data,"sessions",e.Stock?"nightdrive-sandbar-ff6b72ad-stock":"nightdrive-sandbar-ff6b72ad",key),e.Home)??RecipeCarry.SeedFrom(Path.Combine(Data,"sessions",e.Stock?"nightdrive-sandbar-experiments-stock":"nightdrive-sandbar-experiments",key),e.Home)??RecipeCarry.SeedFrom(Path.Combine(Data,"sessions",e.Stock?"sandbar-9d08a24f-defaults":"sandbar-9d08a24f-custom",key),e.Home)??RecipeCarry.SeedFrom(Path.Combine(Data,"sessions","sandbar-c58c1cf",key),e.Home)??RecipeCarry.Seed(Data,key,e.Home); }
 // Returning players should never be asked to set up again: a remembered folder plus any
 // prepared files is enough to go straight to Play. Everything on the Play page stays open.
 internal bool Returning(){string game=Field("Game").Text.Trim();if(!GameLocation.Valid(game))return false;try{string home=SessionHome(game);return HasShaders()||RecipeArchive.HasCatalog(Path.Combine(home,"cache","pipelines"))||Directory.Exists(Path.Combine(SharedGameData.Root(Data,GameLocation.Key(game)),"data"));}catch(IOException){return false;}catch(UnauthorizedAccessException){return false;}}
 void Mark(bool on,string ring,string mark){
  Get<System.Windows.Shapes.Ellipse>(ring).Fill=on?new SolidColorBrush(Color.FromRgb(63,203,184)):new SolidColorBrush(Color.FromRgb(20,38,47));
  Get<System.Windows.Shapes.Ellipse>(ring).Stroke=on?new SolidColorBrush(Color.FromRgb(63,203,184)):new SolidColorBrush(Color.FromRgb(42,74,87));
  var label=Get<TextBlock>(mark);label.Foreground=on?new SolidColorBrush(Color.FromRgb(10,26,32)):new SolidColorBrush(Color.FromRgb(159,184,191));
 }
 bool HasShaders(){
  string game=Field("Game").Text.Trim();if(!GameLocation.Valid(game))return false;
  string dir=Path.Combine(SessionHome(game),"cache","shaders");
  try{return Directory.Exists(dir)&&Directory.EnumerateFiles(dir,"*",SearchOption.AllDirectories).Any();}
  catch(IOException){return false;}catch(UnauthorizedAccessException){return false;}
 }
 void OpenLogs(){
  var game=Field("Game").Text.Trim();var dir=activityHome??(GameLocation.Valid(game)?SessionHome(game):Data);
  Directory.CreateDirectory(dir);Process.Start("explorer.exe",Engine.Quote(dir));
 }
 void ApplyPreset(){
  int preset=Choice("QuickPreset").SelectedIndex;
  if(preset==3){RestoreArenaQuality();Save();State("Quality — Alternative GPU memory applied.");return;}
  if(preset<=1){if(preset==0)RestoreQuality();else RestoreBalanced();Save();State(preset==0?"Quality profile applied.":"Balanced profile applied.");return;}
  Choice("Console").SelectedIndex=1;
  Choice("Resolution").SelectedIndex=0;
  Choice("Dlss").SelectedIndex=0;
  Choice("Fg").SelectedIndex=0;
  Choice("Rays").SelectedIndex=0;
  State("Profile applied. Check your settings before you play.");
 }
 internal void SetOption(string key,string value){options.Set(key,value);}
 internal int CatalogCount {get{return options.CatalogCount;}}
 void ResetSettings(){
  if(MessageBox.Show(View,"Restore the recommended settings? Your game folder, saves, and prepared files will be kept.","Reset Victory settings",MessageBoxButton.OKCancel,MessageBoxImage.Question)!=MessageBoxResult.OK)return;
  Field("Sources").Clear();Get<Expander>("Custom").IsExpanded=false;Get<CheckBox>("AllKnown").IsChecked=Get<CheckBox>("IncludeCompute").IsChecked=false;
  RestoreQuality();Save();State("Quality settings restored");
 }
 static XElement ReadPreset(string resource){
  using(var stream=Assembly.GetExecutingAssembly().GetManifestResourceStream(resource))return XElement.Load(stream);
 }
 internal void RestoreQuality(){RestorePreset(ReadPreset("Quality.xml"),0);}
 internal void RestoreArenaQuality(){
  var preset=ReadPreset("Quality.xml");
  // Preserve Quality's overrides and add the alternative GPU memory policy.
  preset.SetElementValue("extra",String.Join("\n",new[]{
   (string)preset.Element("extra")??"",
   "VICTORY_PAGES_ON_CARD=1","VICTORY_DSTORAGE_HOMES=1",
   "VICTORY_HOMES_UNSHOWN=1","VICTORY_HOMES_EVICT=1","VICTORY_HOMES_EVICT_FRAMES=60"
  }.Where(line=>!String.IsNullOrWhiteSpace(line))));
  RestorePreset(preset,3);
 }
 internal void RestoreBalanced(){
  var preset=ReadPreset("Quality.xml");
  var overrides=ReadPreset("Balanced.xml");
  foreach(var entry in overrides.Elements().Where(e=>e.Name!="settings"))preset.SetElementValue(entry.Name,entry.Value);
  var settings=preset.Element("settings");
  foreach(var entry in overrides.Element("settings").Elements("setting")){
   var existing=settings.Elements("setting").SingleOrDefault(e=>(string)e.Attribute("key")== (string)entry.Attribute("key"));
   if(existing!=null)existing.ReplaceWith(new XElement(entry));else settings.Add(new XElement(entry));
  }
  RestorePreset(preset,1);
 }
 void RestorePreset(XElement preset,int index){
  bool wasLoading=loading;loading=true;
  try {
   Choice("QuickPreset").SelectedIndex=index;
   ApplyRuntimeProfile(preset);
   Get<CheckBox>("AllKnown").IsChecked=(bool?)preset.Element("allKnownPipelines")??false;
   Get<CheckBox>("IncludeCompute").IsChecked=(bool?)preset.Element("includeCompute")??false;
  } finally {loading=wasLoading;}
  ConfigurationChanged();
 }
 async void InspectQueue(){int version=++previewVersion;queueReady=false;Refresh();var status=Get<TextBlock>("QueueStatus");var detail=Get<TextBlock>("QueueDetail");if(!Button("QueueRefresh").IsEnabled){status.Text="Choose your game folder first, then check again.";detail.Text="";return;}status.Text="Checking what you have played…";detail.Text="";try{var engine=Setup(s=>{});string imported=null;var q=await Task.Run(()=>{if(!VendorSetup.Ready(Engine.Runtime))throw new IOException("Choose Reduce stutter or Play to get the graphics components first.");var key=Path.GetFileName(engine.Home);if(!File.Exists(Path.Combine(engine.Cache,"pipelines","known-pipelines.bin"))){using(SharedGameData.Acquire(SharedGameData.Root(Data,key)))imported=SeedRecipes(engine);}return engine.Preview();});if(version!=previewVersion)return;queueReady=q.Known>0;status.Text=q.Known==0?"Nothing recorded yet. Play a scene once, then come back to this page.":"Ready when you are. Reduce stutter picks up where the last run stopped.";detail.Text=(imported==null?"":imported+Environment.NewLine)+"Recipe counts: "+q.Label();}catch(Exception ex){if(version==previewVersion){status.Text=ex.GetBaseException().Message;detail.Text="";}}finally{if(version==previewVersion)Refresh();}}
 async void PortableRecipes(bool import){
  if(busy)return;
  try {
   var report=new List<string>();
   var engine=Setup(report.Add);
   Microsoft.Win32.FileDialog dialog=import?(Microsoft.Win32.FileDialog)new Microsoft.Win32.OpenFileDialog{Title="Add a recipe pack"}:new Microsoft.Win32.SaveFileDialog{Title="Save a shareable recipe pack",FileName="Victory-pipelines.vrecipe",OverwritePrompt=true};
   dialog.Filter="Victory recipe pack (*.vrecipe)|*.vrecipe";dialog.DefaultExt=".vrecipe";dialog.AddExtension=true;
   if(dialog.ShowDialog(View)!=true)return;
   var file=dialog.FileName;
   busy=true;++previewVersion;Refresh();State(import?"Looking for the needed game files…":"Saving your recipe pack…");
   await Task.Run(()=>{using(SharedGameData.Acquire(SharedGameData.Root(Data,Path.GetFileName(engine.Home))))engine.RecipePack(import,file);});
   Field("Report").AppendText(String.Join(Environment.NewLine,report)+Environment.NewLine);
   State(import?"Recipe pack added. Press Reduce stutter before you play.":"Recipe pack saved. No game files included.");
  }catch(Exception ex){State(ex.GetBaseException().Message);Field("Report").AppendText(ex.GetBaseException().Message+Environment.NewLine);}
  finally{busy=false;Refresh();if(import&&page==1)InspectQueue();}
 }
 async void ArchiveRecipes(bool restore){
  if(busy)return;
  try {
   var engine=Setup(s=>{});var dir=Path.Combine(engine.Cache,"pipelines");
   Microsoft.Win32.FileDialog dialog=restore?(Microsoft.Win32.FileDialog)new Microsoft.Win32.OpenFileDialog{Title="Restore Victory recipes"}:new Microsoft.Win32.SaveFileDialog{Title="Back up Victory recipes",OverwritePrompt=true,FileName="Victory-recipes-"+DateTime.Now.ToString("yyyyMMdd-HHmmss")+".zip"};
   dialog.Filter="Victory recipe backup (*.zip)|*.zip";dialog.DefaultExt=".zip";dialog.AddExtension=true;
   if(dialog.ShowDialog(View)!=true)return;
   string zip=dialog.FileName;
   if(!String.Equals(Path.GetExtension(zip),".zip",StringComparison.OrdinalIgnoreCase))throw new IOException("Select a .zip file for the recipe archive.");
   busy=true;++previewVersion;Refresh();State(restore?"Restoring recipe catalog…":"Backing up recipe catalog…");
   string previous=await Task.Run(()=>{
    using(SharedGameData.Acquire(SharedGameData.Root(Data,Path.GetFileName(engine.Home)))) {
     if(restore)return RecipeArchive.Restore(dir,zip);
     RecipeArchive.Backup(dir,zip);return null;
    }
   });
   var report=restore?"Recipes restored. No compilation started." : "Recipe ZIP saved to "+zip;
   if(previous!=null)report+=Environment.NewLine+"Previous recipe catalog: "+previous;
   Field("Report").AppendText(report+Environment.NewLine);State(restore?(previous==null?"Recipes restored.":"Recipes restored — previous catalog backed up in Activity."):"Recipe ZIP saved.");
  } catch(Exception ex){State(ex.GetBaseException().Message);Field("Report").AppendText(ex.GetBaseException().Message+Environment.NewLine);}
  finally{busy=false;Refresh();if(restore&&page==1)InspectQueue();}
 }
 internal string ShaderSource(){if(!Get<Expander>("Custom").IsExpanded)return "";var path=Field("Sources").Text.Trim();if(!Directory.Exists(path))throw new IOException("Choose an extracted game files folder, or collapse that section to use the installed game files.");return path;}
 internal const string ExactWave64Reflections="71883e40620a567a,7168dd781ca7efb9,34992f2b65a789a5";
 void LoadExactWave64(XElement x){
  var lines=Field("Extra").Text.Split((char)10);
  var overrides=lines.Where(l=>l.StartsWith("VICTORY_EXACT64=",StringComparison.OrdinalIgnoreCase)).ToArray();
  bool migrate=x.Element("exactWave64")==null && overrides.Length==1 && overrides[0].TrimEnd((char)13).Substring("VICTORY_EXACT64=".Length)==ExactWave64Reflections;
  if(migrate)Field("Extra").Text=String.Join("\n",lines.Where(l=>l!=overrides[0]));
  Get<CheckBox>("ExactWave64").IsChecked=(bool?)x.Element("exactWave64")??migrate;
 }
 void Load(){if(!File.Exists(settings)){
  string previous=Path.Combine(Data,"launcher-victory-upstream-experiments.xml");
  if(!File.Exists(previous))previous=Path.Combine(Data,"launcher-victory-cnf-experiments.xml");
  if(!File.Exists(previous))previous=Path.Combine(Data,"launcher-victory-sandbar-followups.xml");
  if(!File.Exists(previous))previous=Path.Combine(Data,"launcher-victory-sandbar-ff6b72ad.xml");
  if(!File.Exists(previous))previous=Path.Combine(Data,"launcher-victory-sandbar-tuned.xml");
  if(!String.Equals(settings,ReleaseProfile(),StringComparison.OrdinalIgnoreCase)||!File.Exists(previous)){Field("Game").Text=GameLocation.Find(settings,null);return;}
  LoadProfile(previous);return;
 }LoadProfile(settings);}
 void LoadProfile(string path){var x=XElement.Load(path);nvmeFolder=(string)x.Element("nvmeFolder");if(String.IsNullOrWhiteSpace(nvmeFolder))nvmeFolder=null;nvmeDecided=(bool?)x.Element("nvmeDecided")??(x.Element("nvmePages")!=null);ApplyRuntimeProfile(x);Get<CheckBox>("AllKnown").IsChecked=(bool?)x.Element("allKnownPipelines")??false;Get<CheckBox>("IncludeCompute").IsChecked=(bool?)x.Element("includeCompute")??false;Field("Sources").Text=(string)x.Element("sources")??"";Field("Game").Text=GameLocation.Find(settings,(string)x.Element("game"));Get<Expander>("Custom").IsExpanded=(bool?)x.Element("customSource")??!String.IsNullOrWhiteSpace(Field("Sources").Text);}
 void ApplyRuntimeProfile(XElement x){Choice("RuntimeProfile").SelectedIndex=(bool?)x.Element("stockProfile")==true?1:0;options.Reset();options.Load(x);Get<CheckBox>("DisableCpuVram").IsChecked=(bool?)x.Element("disableCpuVram")??false;Get<CheckBox>("FramegenTextureRoom").IsChecked=(bool?)x.Element("framegenTextureRoom")??false;Field("Extra").Text=String.Join("\n",((string)x.Element("extra")??"").Split((char)10).Where(line=>!SettingsPage.IsRetiredExperiment(line.Split('=')[0].Trim())));LoadExactWave64(x);Get<CheckBox>("NvmePages").IsChecked=(bool?)x.Element("nvmePages")??false;for(int i=0;i<names.Length;i++)Choice(names[i]).SelectedIndex=Math.Max(0,Array.IndexOf(values[i],(string)x.Element(keys[i])));if(x.Element("prompts")==null){var lines=Field("Extra").Text.Split((char)10);var overrides=lines.Select(l=>l.Trim()).Where(l=>l.StartsWith("VICTORY_PROMPTS=",StringComparison.OrdinalIgnoreCase)).ToArray();if(overrides.Length>0){Choice("Prompts").SelectedIndex=overrides.Last().Substring("VICTORY_PROMPTS=".Length)=="keys"?2:1;Field("Extra").Text=String.Join(Environment.NewLine,lines.Where(l=>!l.Trim().StartsWith("VICTORY_PROMPTS=",StringComparison.OrdinalIgnoreCase)));}}Get<CheckBox>("Borderless").IsChecked=(bool?)x.Element("fullscreen")??true;if(x.Element("rayMode")==null&&(bool?)x.Element("rt")==true)Choice("Rays").SelectedIndex=1;}
 void Save(){var x=new XElement("profile",new XElement("stockProfile",IsStock),new XElement("nvmePages",Checked("NvmePages")),new XElement("nvmeDecided",nvmeDecided),new XElement("nvmeFolder",nvmeFolder),new XElement("exactWave64",Checked("ExactWave64")),new XElement("disableCpuVram",Checked("DisableCpuVram")),new XElement("framegenTextureRoom",Checked("FramegenTextureRoom")),new XElement("allKnownPipelines",Checked("AllKnown")),new XElement("includeCompute",Checked("IncludeCompute")),new XElement("customSource",Get<Expander>("Custom").IsExpanded),new XElement("fullscreen",Checked("Borderless")),new XElement("rt",Value(5)!="off"));foreach(var n in new[]{"Game","Sources","Extra"})x.Add(new XElement(n.ToLowerInvariant(),Field(n).Text));for(int i=0;i<names.Length;i++)x.Add(new XElement(keys[i],Value(i)));x.Add(options.Save());Directory.CreateDirectory(Path.GetDirectoryName(settings));x.Save(settings+".new");if(File.Exists(settings))File.Replace(settings+".new",settings,null);else File.Move(settings+".new",settings);GameLocation.Remember(settings,Field("Game").Text.Trim());}
 internal Engine Setup(Action<string> log){string dir=Path.GetFullPath(Field("Game").Text.Trim());if(!File.Exists(Path.Combine(dir,"game_scarlett_master.exe")))throw new IOException("Select a game directory containing game_scarlett_master.exe.");var key=GameLocation.Key(dir);var e=new Engine(dir,SessionHome(dir),log,IsStock);e.AllKnown=Checked("AllKnown");e.IncludeCompute=Checked("IncludeCompute");if(e.Stock)return e;var v=e.Env;v["VICTORY_MENU_CONSOLE"]=Value(0);v["VICTORY_MENU_FILE"]=Path.Combine(e.Home,"sandbar-settings.txt");if(Choice("Console").SelectedIndex==0)v["VICTORY_POOL_MIRROR"]="2199";v["VICTORY_PRESENT_PACE"]="1";if(Value(4)!="default")v["VICTORY_PROMPTS"]=Value(4);v["VICTORY_DLSS"]=Value(2)=="off"?"0":"1";if(Value(2)=="off")v.Remove("VICTORY_DLSS_MODE");else v["VICTORY_DLSS_MODE"]=Value(2);v["VICTORY_FRAMEGEN"]=Choice("Fg").SelectedIndex==0?"0":"1";v["VICTORY_FRAMEGEN_X"]=Choice("Fg").SelectedIndex==0?"0":Value(3).Substring(0,1);v["VICTORY_NATIVE_1440P"]=Choice("Console").SelectedIndex==0&&Choice("Resolution").SelectedIndex==0?"1":"0";v["VICTORY_RENDER_1080P"]=Choice("Console").SelectedIndex==0&&Choice("Resolution").SelectedIndex==1?"1":"0";v["VICTORY_BVH_BUILDER"]=Value(5)=="software"?"1":"0";v["VICTORY_ACTIVATE_RAYS"]=Value(5)!="off"?"1":"0";v["VICTORY_HW_RT"]=Value(5)=="dxr"?"1":"0";if(Value(5)!="software")v["VICTORY_BVH_MISS"]="1";if(Value(0)=="series-s"&&Value(2)=="dlaa")v["VICTORY_DLSS_MODE"]="quality";options.Apply(e);if(Value(5)=="dxr"){v["VICTORY_EXACT64"]=ExactWave64Reflections;v["VICTORY_HW_RT_REFIT"]="1";v["VICTORY_RAYMISS_KEEP"]="1";}foreach(string line in Field("Extra").Text.Split((char)10).Select(lineText=>lineText.TrimEnd((char)13))){if(new[]{"VICTORY_GAME_DIR=","VICTORY_HOME=","VICTORY_CACHE_DIR=","VICTORY_DATA_DIR=","VICTORY_CONFIG=","VICTORY_SHADER_WORKER_GRANT="}.Any(line.StartsWith))throw new ArgumentException("Session paths are managed by the launcher.");if(!SettingsPage.IsRetiredExperiment(line.Split('=')[0].Trim()))e.Option(line);}
 bool sparse=Checked("NvmePages");
 v["VICTORY_FILE_BACKED_PAGES"]=sparse?"1":"0";
 v["VICTORY_WINDOWS_FILE_BACKED_PAGES"]=v["VICTORY_FILE_BACKED_PAGES"];
 v.Remove("VICTORY_PHYSICAL_PAGES_DIR");
 if(sparse)v["VICTORY_PHYSICAL_PAGES_DIR"]=Path.Combine(nvmeFolder??Path.Combine(Engine.Root,"scratch","physical-pages"),key);
 if(Checked("ExactWave64")&&!v.ContainsKey("VICTORY_EXACT64"))v["VICTORY_EXACT64"]=ExactWave64Reflections;
 if(Checked("DisableCpuVram"))foreach(var keyName in new[]{"VICTORY_WINDOWS_BAR_MB","VICTORY_SEND_BAR","VICTORY_WC_BAR","VICTORY_CARD_POOLS","VICTORY_CARD_WC_POOL"})v[keyName]="0";
 string fg;
 if(v.TryGetValue("VICTORY_FSR_FRAMEGEN",out fg)&&(fg=="1"||fg=="4")){
  if(Value(3)=="Off")v["VICTORY_FSR_FRAMEGEN"]="0";
  else {
   v["VICTORY_FRAMEGEN"]="0";
   v["VICTORY_FRAMEGEN_X"]="2";
   if(fg=="4"){v["VICTORY_PC_FSR"]="1";v["VICTORY_DLSS"]="0";v["VICTORY_DLSS_MODE"]="quality";}
  }
 }
 string fgOn;bool generated=(v.TryGetValue("VICTORY_FRAMEGEN",out fgOn)&&fgOn=="1")||(v.TryGetValue("VICTORY_FSR_FRAMEGEN",out fgOn)&&(fgOn=="1"||fgOn=="4"));
 if(Checked("FramegenTextureRoom")&&generated&&!v.ContainsKey("VICTORY_TEXTURE_ROOM_PERCENT")){v["VICTORY_TEXTURE_ROOM_PERCENT"]="80";v["VICTORY_FRAMEGEN_ROOM_RESERVE"]="1";}if(v.ContainsKey("VICTORY_MNK")&&v["VICTORY_MNK"]=="1"&&!v.ContainsKey("VICTORY_MNK_BINDINGS"))v["VICTORY_MNK_BINDINGS"]=Path.Combine(e.Home,"bindings.ini");return e;}
 static void ValidatePlay(Engine engine){
  string fsr, folder;
  if(!engine.Env.TryGetValue("VICTORY_FSR_FRAMEGEN",out fsr)||(fsr!="1"&&fsr!="4"))return;
  if(fsr=="1"&&(!engine.Env.ContainsKey("VICTORY_DLSS_MODE")||engine.Env["VICTORY_DLSS_MODE"]=="dlaa"||engine.Env["VICTORY_DLSS"]!="1"))throw new IOException("FSR 3 needs DLSS upscaling. Select Quality, Balanced, Performance or Ultra Performance on Play, or switch the frame generation backend to NVIDIA DLSS.");
  if(!engine.Env.TryGetValue("VICTORY_FIDELITYFX_DIR",out folder)||String.IsNullOrWhiteSpace(folder))folder=Path.Combine(Engine.Runtime,"fidelityfx");
  if(!File.Exists(Path.Combine(folder,"amd_fidelityfx_loader_dx12.dll"))||!File.Exists(Path.Combine(folder,"amd_fidelityfx_framegeneration_dx12.dll")))throw new IOException("AMD frame generation needs the signed FidelityFX SDK. Select its folder in Settings → Frame generation, or use NVIDIA DLSS.");
 }
 static void SeedBindings(Engine engine){
  string path;if(!engine.Env.TryGetValue("VICTORY_MNK_BINDINGS",out path)||path!=Path.Combine(engine.Home,"bindings.ini")||File.Exists(path))return;
  File.Copy(Path.Combine(Engine.Runtime,"bindings.ini"),path,false);
 }
 async void Start(string op){if(busy)return;var q=new ConcurrentQueue<string>();var timer=new DispatcherTimer{Interval=TimeSpan.FromMilliseconds(250)};var log=Field("Report");Action flush=()=>{string line;var b=new StringBuilder();while(q.TryDequeue(out line))b.AppendLine(line);if(b.Length!=0){if(log.Text.Length>32000)log.Clear();log.AppendText(b.ToString());log.ScrollToEnd();}};
 bool refreshPipelines=false;FileStream saveLease=null;try{ConsiderSparseStorage(SparseStorage.TryDefault);Save();var engine=Setup(q.Enqueue);activityHome=engine.Home;if(op=="play"){string key=Path.GetFileName(engine.Home);saveLease=SharedGameData.Acquire(SharedGameData.Root(Data,key));if(!engine.Stock){string sparseFolder;if(engine.Env.TryGetValue("VICTORY_PHYSICAL_PAGES_DIR",out sparseFolder))SparseStorage.Validate(sparseFolder,engine.Game);SeedBindings(engine);ValidatePlay(engine);}engine.Env["VICTORY_DATA_DIR"]=SharedGameData.Prepare(Data,key,choices=>SaveHistory.Choose(View,choices));var imported=SeedRecipes(engine);if(imported!=null)engine.Say(imported);}else if(op=="prepare"||op.EndsWith("pipelines")){saveLease=SharedGameData.Acquire(SharedGameData.Root(Data,Path.GetFileName(engine.Home)));}string model=Value(0),src=op.EndsWith("shaders")?ShaderSource():"";bool full=!engine.Stock&&Checked("Borderless");busy=true;Refresh();Navigate(3);log.Text=(op=="play"?"Starting the game…":"Getting things ready for this game…")+Environment.NewLine;State(op=="play"?"Game running":"Getting things ready…");timer.Tick+=(s,e)=>flush();timer.Start();await Task.Run(()=>{VendorSetup.Ensure(Engine.Runtime,engine.Say);if(op=="play"){int rc=engine.Run(engine.PlayArguments(model),full);if(rc!=0)throw new IOException("Game exited with code "+rc);}else if(op=="prepare"){
 engine.Shaders(false,"");
 try{engine.AddStarterPack();}catch(IOException ex){engine.Say("Starter pack was not added: "+ex.Message);}
 if(!RecipeArchive.HasCatalog(Path.Combine(engine.Cache,"pipelines")))SeedRecipes(engine);
 if(RecipeArchive.HasCatalog(Path.Combine(engine.Cache,"pipelines")))engine.Pipelines(false);
 else engine.Say("Graphics files are ready. Nothing recorded from play yet: play a scene once, then come back to Smoother play if you want less stutter there.");
 }else if(op.EndsWith("shaders"))engine.Shaders(op.StartsWith("re-"),src);else engine.Pipelines(op.StartsWith("re-"));});refreshPipelines=op!="play";State(op=="play"?"Game closed":"All set — play when you are ready");}catch(Exception ex){if(ex.GetBaseException() is VendorSetup.NeedsVisualCpp && MessageBox.Show(View,"Install the x64 Visual C++ Redistributable, then try again. Open the Microsoft download page?","One more thing before you play",MessageBoxButton.YesNo)==MessageBoxResult.Yes){try{System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo(VendorSetup.VisualCppHelp){UseShellExecute=true});}catch(System.ComponentModel.Win32Exception){}}q.Enqueue(ex.GetBaseException().Message);Navigate(3);State("Operation did not complete — see Activity.");}finally{if(saveLease!=null)saveLease.Dispose();timer.Stop();flush();busy=false;Refresh();if(refreshPipelines&&op=="prepare")Navigate(0,false);else if(refreshPipelines)InspectQueue();}}
 static string ReleaseProfile(){return Path.Combine(Data,"launcher-victory-upstream-integration.xml");}
 [STAThread] static int Main(string[] args){try{if(args.Length>=1&&args.Length<=2&&args[0]=="--setup-runtime"){var dir=args.Length==2?RuntimeStore.Resolve(Path.GetFullPath(args[1]),Path.Combine(AppDomain.CurrentDomain.BaseDirectory,"runtime"),null):Engine.Runtime;VendorSetup.Ensure(dir,Console.WriteLine);Console.WriteLine(dir);return 0;}if(Engine.Hash(Engine.Exe)!=Engine.Pin)throw new IOException("Pinned Victory executable does not match this release.");var app=new Application();if(args.Length==2&&args[0]=="--import-recipes"){if(!GameLocation.Valid(args[1]))throw new IOException("Game not found");string key=GameLocation.Key(args[1]);using(SharedGameData.Acquire(SharedGameData.Root(Data,key))){Console.WriteLine(RecipeCarry.Seed(Data,key,Path.Combine(Data,"sessions",ExperimentSession,key))??"No import needed or no unique source available.");}return 0;}if(args.Contains("--pipeline-status")){var launcher=new Launcher(ReleaseProfile());var e=launcher.Setup(Console.WriteLine);var q=e.Preview();Console.WriteLine(e.Plan().FileName+" | "+q.Fingerprint+" | "+q.Label());return 0;}if(args.Contains("--self-test"))return Tests.Run();bool created;using(var m=new Mutex(true,"Local\\VictoryLaunchera14f7ee4",out created)){if(!created){MessageBox.Show("Close the other Victory Launcher window first.");return 1;}return app.Run(new Launcher(ReleaseProfile()).View);}}catch(Exception e){Console.Error.WriteLine(e);if(args.Length==0)MessageBox.Show(e.Message,"Victory Launcher");return 1;}}
}
