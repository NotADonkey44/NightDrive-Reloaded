using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Data;
using System.Windows.Media;

// Installed files, not claims that a plugin has attached to the running title.
// Uses the same enumeration and toggle contracts as the Play setup path.
internal sealed class ModsPage {
    internal sealed class Item {
        public string Name {get;set;}
        public string Kind {get;set;}
        public string State {get;set;}
        public string Path {get;set;}
        public string Size {get;set;}
        public string Modified {get;set;}
        internal string Root;
        internal bool Mutable {get {return State=="Enabled"||State=="Disabled";}}
    }
    readonly Window owner;
    readonly string home,backupRoot;
    readonly Func<bool> busy;
    readonly Action<string,Func<Action<string>,Task>> job;
    readonly Func<string> loaderStatus;
    readonly TextBox search=new TextBox {MinWidth=180,Margin=new Thickness(0,4,12,8)};
    readonly ComboBox kind=new ComboBox {ItemsSource=new[]{"All types","Native","VISE plugin","Luau script"},SelectedIndex=0,MinWidth=125};
    readonly ComboBox state=new ComboBox {ItemsSource=new[]{"All states","Enabled","Disabled","Conflict","Unsafe"},SelectedIndex=0,MinWidth=120};
    readonly TextBlock summary=new TextBlock(),notice=new TextBlock(),details=new TextBlock(),loaders=new TextBlock();
    readonly ProgressBar progress=new ProgressBar {IsIndeterminate=true,Height=4,Margin=new Thickness(0,4,0,10),Visibility=Visibility.Collapsed};
    readonly DataGrid list=new DataGrid {AutoGenerateColumns=false,IsReadOnly=true,CanUserAddRows=false,CanUserDeleteRows=false,SelectionMode=DataGridSelectionMode.Extended,SelectionUnit=DataGridSelectionUnit.FullRow,HeadersVisibility=DataGridHeadersVisibility.Column,RowHeaderWidth=0,MinHeight=220,Height=300,EnableRowVirtualization=true,EnableColumnVirtualization=true};
    readonly List<Button> mutations=new List<Button>();
    List<Item> items=new List<Item>();
    int refreshGeneration;
    internal readonly StackPanel View=new StackPanel();
    internal ModsPage(Window owner,string home,string backupRoot,Func<bool> busy,Action<string,Func<Action<string>,Task>> job,Func<string> loaderStatus) {
        this.owner=owner;this.home=home;this.backupRoot=backupRoot;this.busy=busy;this.job=job;this.loaderStatus=loaderStatus;
        foreach(var text in new[]{summary,notice,details,loaders}) {text.Foreground=(Brush)owner.Resources["Muted"];text.Margin=new Thickness(0,4,0,10);}
        View.Children.Add(loaders);
        View.Children.Add(progress);
        var filters=new WrapPanel();filters.Children.Add(new TextBlock {Text="Search installed mods",Foreground=(Brush)owner.Resources["Muted"],VerticalAlignment=VerticalAlignment.Center,Margin=new Thickness(0,0,10,8)});filters.Children.Add(search);filters.Children.Add(kind);filters.Children.Add(state);View.Children.Add(filters);
        System.Windows.Automation.AutomationProperties.SetName(search,"Search installed mods");System.Windows.Automation.AutomationProperties.SetName(kind,"Filter mod type");System.Windows.Automation.AutomationProperties.SetName(state,"Filter mod status");
        search.TextChanged+=(s,e)=>Filter();kind.SelectionChanged+=(s,e)=>Filter();state.SelectionChanged+=(s,e)=>Filter();
        View.Children.Add(summary);
        list.Background=(Brush)owner.Resources["FieldFill"];list.Foreground=Brushes.WhiteSmoke;list.BorderBrush=(Brush)owner.Resources["FieldLine"];list.GridLinesVisibility=DataGridGridLinesVisibility.None;
        var rowStyle=new Style(typeof(DataGridRow));rowStyle.Setters.Add(new Setter(Control.BackgroundProperty,(Brush)owner.Resources["FieldFill"]));rowStyle.Setters.Add(new Setter(Control.ForegroundProperty,Brushes.WhiteSmoke));
        var selected=new Trigger {Property=DataGridRow.IsSelectedProperty,Value=true};selected.Setters.Add(new Setter(Control.BackgroundProperty,new SolidColorBrush(Color.FromRgb(30,66,81))));rowStyle.Triggers.Add(selected);list.RowStyle=rowStyle;
        var header=new Style(typeof(DataGridColumnHeader));header.Setters.Add(new Setter(Control.BackgroundProperty,(Brush)owner.Resources["CardFill"]));header.Setters.Add(new Setter(Control.ForegroundProperty,Brushes.WhiteSmoke));header.Setters.Add(new Setter(Control.PaddingProperty,new Thickness(10,8,10,8)));list.ColumnHeaderStyle=header;
        Column("Mod / script","Name",new DataGridLength(1,DataGridLengthUnitType.Star));Column("Type","Kind",new DataGridLength(110));Column("State","State",new DataGridLength(90));Column("Size","Size",new DataGridLength(80));
        list.SelectionChanged+=(s,e)=>Selection();System.Windows.Automation.AutomationProperties.SetName(list,"Installed mods and scripts");View.Children.Add(list);
        View.Children.Add(notice);
        var actions=new WrapPanel();Add(actions,"Enable selected",()=>Toggle(true),true);Add(actions,"Disable selected",()=>Toggle(false),true);Add(actions,"Remove selected…",Remove,true);Add(actions,"Refresh",()=>Refresh());Add(actions,"Open selected folder",OpenSelected);View.Children.Add(actions);
        details.Text="Select a mod to see its file location and status. Ctrl or Shift selects several mods.";View.Children.Add(details);
        var help=new TextBlock {Style=(Style)owner.Resources["Hint"],Text="Enabled means the file is available on the next Play launch, not that it is currently loaded. Loader switches above must also be enabled. Conflicts and linked files are shown but never changed automatically. Removal keeps a recoverable copy; it does not remove a mod's accompanying settings or data."};View.Children.Add(help);
        var recovery=new WrapPanel();Add(recovery,"Open removed-mod backups",()=>OpenFolder(backupRoot));Add(recovery,"Open VISE configuration",()=> {string p=System.IO.Path.Combine(home,"vise.ini");if(!File.Exists(p))throw new IOException("Install VISE first.");System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo(p){UseShellExecute=true});});View.Children.Add(recovery);
        Selection();
    }
    void Column(string title,string binding,DataGridLength width) {list.Columns.Add(new DataGridTextColumn {Header=title,Binding=new Binding(binding),Width=width});}
    internal void ReportOperation(string text,bool running) {notice.Text=text;progress.Visibility=running?Visibility.Visible:Visibility.Collapsed;loaders.Text=loaderStatus();Selection();}
    void Add(Panel panel,string text,Action action,bool mutate=false) {var b=new Button {Content=text,Margin=new Thickness(0,6,8,6)};b.Click+=(s,e)=> {try {action();}catch(Exception error){notice.Text=error.Message;}};panel.Children.Add(b);if(mutate)mutations.Add(b);}
    internal static List<Item> Read(string home,string nativeRoot) {
        var result=new List<Item>();
        Append(result,LarpMods.Enumerate(nativeRoot),"Native",null);
        if(LarpMods.Vise.IsInstalled(home)) {
            foreach(bool scripts in new[]{false,true}) {
                var v=scripts?LarpMods.Vise.EnumerateScripts(home):LarpMods.Vise.EnumeratePlugins(home);
                Append(result,new LarpMods.ModsView {Root=v.ActiveDirectory,Enabled=v.Enabled,Disabled=v.Disabled,Conflicts=v.Conflicts,Unsafe=v.Unsafe},scripts?"Luau script":"VISE plugin",v.DisabledDirectory);
            }
        }
        return result.OrderBy(x=>x.Kind).ThenBy(x=>x.Name,StringComparer.OrdinalIgnoreCase).ToList();
    }
    static void Append(List<Item> target,LarpMods.ModsView v,string type,string disabledRoot) {
        foreach(var group in new[]{(v.Enabled,"Enabled"),(v.Disabled,"Disabled"),(v.Conflicts,"Conflict"),(v.Unsafe,"Unsafe")})foreach(string name in group.Item1) {
            string path=System.IO.Path.Combine(v.Root,name);
            if(group.Item2=="Disabled") {string moved=disabledRoot==null?path+LarpMods.DisabledSuffix:System.IO.Path.Combine(disabledRoot,name);path=File.Exists(moved)?moved:path+LarpMods.DisabledSuffix;}
            var item=new Item {Name=name,Kind=type,State=group.Item2,Root=v.Root,Path=path,Size="—",Modified="—"};
            if(item.Mutable&&File.Exists(path)) {var info=new FileInfo(path);item.Size=info.Length>=1048576?(info.Length/1048576.0).ToString("0.0")+" MiB":(info.Length/1024.0).ToString("0.0")+" KiB";item.Modified=info.LastWriteTime.ToString("g");}
            target.Add(item);
        }
    }
    internal static IEnumerable<Item> Match(IEnumerable<Item> source,string query,string type,string status) {return source.Where(x=>(String.IsNullOrWhiteSpace(query)||x.Name.Contains(query.Trim(),StringComparison.OrdinalIgnoreCase))&&(type=="All types"||x.Kind==type)&&(status=="All states"||x.State==status));}
    internal void Refresh() {
        int version=++refreshGeneration;loaders.Text=loaderStatus();notice.Text="Reading installed mods…";
        // Headless tests have no dispatcher synchronization context. Explicitly post
        // completion, rather than allowing await to touch WPF from a pool thread.
        Task.Run(()=>Read(home,LarpMods.ModsRoot())).ContinueWith(task=> {
            owner.Dispatcher.BeginInvoke(new Action(()=> {
                if(version!=refreshGeneration)return;
                if(task.IsFaulted) {if(!busy())notice.Text="Could not read mod files: "+task.Exception.GetBaseException().Message;return;}
                items=task.Result;Filter();
                if(!busy())notice.Text=items.Count==0?"No mods installed. Use Add native mods, or install VISE and add plugins or Luau scripts.":"File changes take effect on the next Play launch. Refresh picks up changes made outside the launcher.";
                Selection();
            }));
        });
    }
    void Filter() {if(kind.SelectedItem==null||state.SelectedItem==null)return;var visible=Match(items,search.Text,(string)kind.SelectedItem,(string)state.SelectedItem).ToList();list.ItemsSource=visible;summary.Text=items.Count+" installed  •  "+items.Count(x=>x.State=="Enabled")+" enabled  •  "+items.Count(x=>x.State=="Disabled")+" disabled  •  "+items.Count(x=>!x.Mutable)+" need attention  •  "+visible.Count+" shown";Selection();}
    void Selection() {var selected=list.SelectedItems.Cast<Item>().ToArray();foreach(var b in mutations)b.IsEnabled=!busy()&&selected.Length>0&&selected.All(x=>x.Mutable);details.Text=selected.Length==1?selected[0].Name+" — "+selected[0].Kind+" / "+selected[0].State+"\n"+selected[0].Path+"\nLast modified: "+selected[0].Modified:selected.Length>1?selected.Length+" files selected.":"Select a mod to see its file location and status. Ctrl or Shift selects several mods.";}
    void Toggle(bool enabled) {var selected=list.SelectedItems.Cast<Item>().Where(x=>x.Mutable).ToArray();job(enabled?"Enabling mods":"Disabling mods",log=>Task.Run(()=> {foreach(var item in selected) {if(item.Kind=="Native")LarpMods.SetEnabled(item.Root,item.Name,enabled);else if(item.Kind=="Luau script")LarpMods.Vise.SetScriptEnabled(home,item.Name,enabled);else LarpMods.Vise.SetPluginEnabled(home,item.Name,enabled);log((enabled?"Enabled ":"Disabled ")+item.Name);}}));}
    void Remove() {
        var selected=list.SelectedItems.Cast<Item>().Where(x=>x.Mutable).ToArray();if(selected.Length==0)return;
        if(MessageBox.Show(owner,"Remove "+selected.Length+" selected mod file(s)?\n\nThey will be moved to a recovery folder. Companion settings and mod data are kept.","Remove mods",MessageBoxButton.OKCancel,MessageBoxImage.Warning)!=MessageBoxResult.OK)return;
        job("Removing mods",log=>Task.Run(()=> {foreach(var item in selected){string saved=Archive(item,backupRoot);log("Removed "+item.Name+"; recover from "+saved);}}));
    }
    internal static string Archive(Item item,string backupRoot) {
        if(!item.Mutable)throw new IOException("Resolve conflicting or linked files before removing them.");
        // Re-read the actual state; never follow a stale selection through a symlink.
        if(!File.Exists(item.Path)||(File.GetAttributes(item.Path)&FileAttributes.ReparsePoint)!=0)throw new IOException("The mod file moved or is linked; refresh first.");
        if((File.GetAttributes(item.Root)&FileAttributes.ReparsePoint)!=0)throw new IOException("The mod folder is linked.");
        string root=System.IO.Path.GetFullPath(item.Root).TrimEnd(System.IO.Path.DirectorySeparatorChar)+System.IO.Path.DirectorySeparatorChar;
        string file=System.IO.Path.GetFullPath(item.Path);
        if(!file.StartsWith(root,StringComparison.OrdinalIgnoreCase))throw new IOException("The selected file is outside its mod folder.");
        for(string parent=System.IO.Path.GetDirectoryName(file);parent!=null&&parent.StartsWith(root,StringComparison.OrdinalIgnoreCase);parent=System.IO.Path.GetDirectoryName(parent))
            if((File.GetAttributes(parent)&FileAttributes.ReparsePoint)!=0)throw new IOException("The selected mod is inside a linked folder.");
        string target=System.IO.Path.Combine(backupRoot,Guid.NewGuid().ToString("N"));Directory.CreateDirectory(target);string dest=System.IO.Path.Combine(target,System.IO.Path.GetFileName(item.Path));File.Copy(item.Path,dest,false);
        File.WriteAllText(System.IO.Path.Combine(target,"original-location.txt"),item.Path);File.Delete(item.Path);return dest;
    }
    void OpenSelected() {var item=list.SelectedItem as Item;if(item!=null)OpenFolder(System.IO.Path.GetDirectoryName(item.Path));}
    static void OpenFolder(string path) {Directory.CreateDirectory(path);System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo("explorer.exe"){Arguments="\""+path+"\"",UseShellExecute=true});}
    internal static void Test(string root) {
        string native=System.IO.Path.Combine(root,"native");Directory.CreateDirectory(native);File.WriteAllText(System.IO.Path.Combine(native,"One.asi"),"one");File.WriteAllText(System.IO.Path.Combine(native,"Two.dll.off"),"two");File.WriteAllText(System.IO.Path.Combine(native,"Clash.asi"),"a");File.WriteAllText(System.IO.Path.Combine(native,"Clash.asi.off"),"b");
        var all=Read(System.IO.Path.Combine(root,"no-vise"),native);if(all.Count!=3||all.Count(x=>x.State=="Enabled")!=1||all.Count(x=>x.State=="Disabled")!=1||all.Count(x=>x.State=="Conflict")!=1)throw new Exception("Mod manager inventory lost file states.");
        if(Match(all,"ONE","Native","Enabled").Count()!=1||Match(all,"","All types","Disabled").Count()!=1)throw new Exception("Mod manager filters failed.");
        var off=all.Single(x=>x.State=="Disabled");if(!off.Path.EndsWith(".off"))throw new Exception("Disabled mod detail has wrong location.");var saved=Archive(off,System.IO.Path.Combine(root,"backups"));if(!File.Exists(saved)||File.Exists(off.Path)||File.ReadAllText(saved)!="two")throw new Exception("Removed mod was not preserved for recovery.");
        LarpMods.SetEnabled(native,"One.asi",false);if(Read(System.IO.Path.Combine(root,"no-vise"),native).Single(x=>x.Name=="One.asi").State!="Disabled")throw new Exception("Manager toggle state did not refresh.");
        try {Archive(all.Single(x=>x.State=="Conflict"),System.IO.Path.Combine(root,"backups"));throw new Exception("Conflicted mod removal accepted.");}catch(IOException) {}
        string home=System.IO.Path.Combine(root,"vise-test");Directory.CreateDirectory(home);
        File.WriteAllText(System.IO.Path.Combine(home,"vise_core.dll"),"inventory fixture");File.WriteAllText(System.IO.Path.Combine(home,"xinput1_4.dll"),"inventory fixture");
        File.WriteAllText(System.IO.Path.Combine(home,"vise.ini"),"[vise]\nplugins_dir=custom/plugins\nscripts_dir=custom/scripts\n");
        string plugins=System.IO.Path.Combine(home,"custom/plugins"),scripts=System.IO.Path.Combine(home,"custom/scripts");Directory.CreateDirectory(plugins);Directory.CreateDirectory(System.IO.Path.Combine(scripts,".disabled"));
        File.WriteAllText(System.IO.Path.Combine(plugins,"Photo.asi"),"fixture");File.WriteAllText(System.IO.Path.Combine(scripts,".disabled/Tour.luau"),"fixture");
        var mixed=Read(home,native);
        if(mixed.Count!=4||mixed.Single(x=>x.Name=="Tour.luau").Kind!="Luau script"||mixed.Single(x=>x.Name=="Tour.luau").State!="Disabled")throw new Exception("Unified VISE inventory lost configured paths or script states.");
        LarpMods.Vise.SetScriptEnabled(home,"Tour.luau",true);LarpMods.Vise.SetPluginEnabled(home,"Photo.asi",false);
        mixed=Read(home,native);if(mixed.Single(x=>x.Name=="Tour.luau").State!="Enabled"||mixed.Single(x=>x.Name=="Photo.asi").State!="Disabled")throw new Exception("Unified VISE inventory did not follow plugin/script toggles.");
        Archive(mixed.Single(x=>x.Name=="Photo.asi"),System.IO.Path.Combine(root,"backups"));if(File.Exists(System.IO.Path.Combine(plugins,".disabled/Photo.asi")))throw new Exception("Disabled plugin was not moved to recovery.");
    }
    internal void TestView(string root) {
        items=Read(System.IO.Path.Combine(root,"no-vise"),System.IO.Path.Combine(root,"native"));Filter();
        if(list.Items.Count!=2||!summary.Text.Contains("2 installed"))throw new Exception("Visible mod inventory did not match installed files.");
        state.SelectedItem="Disabled";
        if(list.Items.Count!=1)throw new Exception("Visible disabled filter did not apply.");
        list.SelectedItem=list.Items[0];
        if(mutations.Any(x=>!x.IsEnabled)||!details.Text.Contains("One.asi.off"))throw new Exception("Selection did not enable actions or show the correct file.");
        search.Text="not-installed";if(list.Items.Count!=0||mutations.Any(x=>x.IsEnabled))throw new Exception("Empty search left stale selected mod actions.");
        search.Text="";state.SelectedItem="Conflict";list.SelectedItem=list.Items[0];
        if(mutations.Any(x=>x.IsEnabled))throw new Exception("Conflict selection enabled destructive mod actions.");
        state.SelectedItem="All states";
        View.Measure(new Size(720,double.PositiveInfinity));View.Arrange(new Rect(0,0,720,View.DesiredSize.Height));View.UpdateLayout();
        if(list.ActualWidth<=0||list.ActualHeight<220||list.Columns.Any(x=>x.ActualWidth<=0))throw new Exception("Mod manager list or columns did not lay out.");
    }
}
