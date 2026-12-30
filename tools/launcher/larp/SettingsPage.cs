using System;
using System.Collections.Generic;
using System.Linq;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Media;

// A single presentation surface for profile-backed settings. Search spans all
// groups; tabs keep ordinary browsing compact. Controls are moved, not cloned.
internal sealed class SettingsPage {
    internal readonly StackPanel View=new StackPanel();
    internal readonly TabControl Tabs=new TabControl();
    internal readonly TextBox Search=new TextBox {Margin=new Thickness(0,8,0,8)};
    readonly TextBlock count=new TextBlock();
    readonly Window window;
    readonly Dictionary<string,StackPanel> groups=new Dictionary<string,StackPanel>();
    readonly Dictionary<string,TabItem> tabs=new Dictionary<string,TabItem>();
    readonly List<(string Search,FrameworkElement Row,string Group)> rows=new();
    internal SettingsPage(Window window,string title,string description) {
        this.window=window;
        View.Children.Add(new TextBlock {Text=title,Style=(Style)window.Resources["Heading"]});
        View.Children.Add(new TextBlock {Text=description,Style=(Style)window.Resources["Hint"]});
        AutomationProperties.SetName(Search,"Search "+title+" settings");
        Search.ToolTip="Search all groups by name, runtime key or description.";
        View.Children.Add(Search);count.Style=(Style)window.Resources["Hint"];View.Children.Add(count);
        Tabs.Style=(Style)window.Resources["PlayTabs"];Tabs.Margin=new Thickness(0,4,0,0);View.Children.Add(Tabs);
        Search.TextChanged+=(s,e)=>Filter();
    }
    internal StackPanel Group(string name) {
        if(groups.TryGetValue(name,out var existing))return existing;
        var body=new StackPanel();var border=new Border {Style=(Style)window.Resources["Card"],Child=body};
        var tab=new TabItem {Header=name,Content=border};AutomationProperties.SetName(tab,name+" settings");
        groups.Add(name,body);tabs.Add(name,tab);Tabs.Items.Add(tab);return body;
    }
    internal void Add(string key,string label,string group,FrameworkElement row,string description) {
        if(row is StackPanel stack&&stack.Children.Count>=2) {
            var heading=stack.Children[0];var control=stack.Children[1];stack.Children.Remove(heading);stack.Children.Remove(control);
            var grid=new Grid {Margin=new Thickness(0,8,0,4)};
            grid.ColumnDefinitions.Add(new ColumnDefinition {Width=new GridLength(1,GridUnitType.Star)});
            grid.ColumnDefinitions.Add(new ColumnDefinition {Width=new GridLength(1,GridUnitType.Star)});
            grid.RowDefinitions.Add(new RowDefinition {Height=GridLength.Auto});grid.RowDefinitions.Add(new RowDefinition {Height=GridLength.Auto});
            if(heading is FrameworkElement h){h.Margin=new Thickness(0,4,16,0);h.VerticalAlignment=VerticalAlignment.Center;}
            Grid.SetColumn(control,1);grid.Children.Add(heading);grid.Children.Add(control);stack.Children.Insert(0,grid);
            grid.SizeChanged+=(s,e)=>{bool narrow=grid.ActualWidth<440;Grid.SetRow(control,narrow?1:0);Grid.SetColumn(control,narrow?0:1);Grid.SetColumnSpan(control,narrow?2:1);Grid.SetColumnSpan(heading,narrow?2:1);};
            stack.Children.Add(new TextBlock {Text=key,Foreground=(Brush)window.Resources["Muted"],FontSize=10,Margin=new Thickness(0,0,0,8)});
        }
        Group(group).Children.Add(row);rows.Add((label+" "+key+" "+description,row,group));Filter();
    }
    internal void Filter() {
        string text=Search.Text.Trim();int visible=0;
        foreach(var row in rows) {bool show=row.Search.IndexOf(text,StringComparison.OrdinalIgnoreCase)>=0;row.Row.Visibility=show?Visibility.Visible:Visibility.Collapsed;if(show)visible++;}
        foreach(var pair in tabs)pair.Value.Visibility=rows.Any(r=>r.Group==pair.Key&&r.Row.Visibility==Visibility.Visible)||!rows.Any(r=>r.Group==pair.Key)?Visibility.Visible:Visibility.Collapsed;
        if(Tabs.SelectedItem is not TabItem selected||selected.Visibility==Visibility.Collapsed)Tabs.SelectedItem=tabs.Values.FirstOrDefault(t=>t.Visibility==Visibility.Visible);
        count.Text=rows.Count+" settings • "+visible+" shown"+(visible==0?" — no matching settings":"");
    }
    internal int Count=>rows.Count;
    internal void TestSearch() {
        if(rows.Count==0)return;
        Search.Text="no-such-setting-xyz";if(rows.Any(r=>r.Row.Visibility==Visibility.Visible))throw new Exception("Settings search did not filter controls.");
        Search.Text="";if(rows.Any(r=>r.Row.Visibility!=Visibility.Visible))throw new Exception("Settings search did not restore controls.");
    }
}

// The combo is the existing profile model only. Users edit a bounded number
// with a default toggle and +/- buttons; invalid text never overwrites it.
internal sealed class SettingNumber : StackPanel {
    internal readonly TextBox Input=new TextBox {MinWidth=32,Margin=new Thickness(0,0,6,0)};
    internal readonly CheckBox Automatic=new CheckBox {Content="Runtime default",Margin=new Thickness(0,4,0,8)};
    internal readonly TextBlock Error=new TextBlock {TextWrapping=TextWrapping.Wrap};
    readonly ComboBox model;readonly double min,max;readonly bool integer;bool syncing;
    internal SettingNumber(ComboBox model,double min,double max,bool integer,Action edited) {
        this.model=model;this.min=min;this.max=max;this.integer=integer;
        Automatic.Foreground=Brushes.LightGray;
        Children.Add(Automatic);var line=new DockPanel();var buttons=new StackPanel {Orientation=Orientation.Horizontal};
        foreach(int delta in new[]{-1,1}) {var button=new Button {Content=delta<0?"−":"+",Padding=new Thickness(6,3,6,3)};button.Click+=(s,e)=>{
            double value=double.TryParse(Input.Text,System.Globalization.NumberStyles.Float,System.Globalization.CultureInfo.InvariantCulture,out var v)?v:min;
            double step=integer||max-min>10?1:0.1;
            Automatic.IsChecked=false;Input.Text=Math.Round(Math.Clamp(value+delta*step,min,max),8).ToString(System.Globalization.CultureInfo.InvariantCulture);
        };buttons.Children.Add(button);}
        DockPanel.SetDock(buttons,Dock.Right);line.Children.Add(buttons);line.Children.Add(Input);Children.Add(line);Children.Add(Error);
        Error.Foreground=Brushes.OrangeRed;
        Input.ToolTip=(integer?"Whole number":"Number")+" from "+min+" to "+max+". Empty values use the runtime default.";
        Automatic.Checked+=(s,e)=>{if(!syncing){model.SelectedIndex=0;Refresh();edited();}};
        Automatic.Unchecked+=(s,e)=>{if(!syncing){Input.IsEnabled=true;Commit();}};
        Input.TextChanged+=(s,e)=>{if(!syncing)Commit();};model.SelectionChanged+=(s,e)=>Refresh();Refresh();
    }
    void Commit() {
        if(Automatic.IsChecked==true)return;
        if(!TryValue(Input.Text,min,max,integer,out var value)){Error.Text=Input.ToolTip.ToString();return;}
        Error.Text="";string text=value.ToString(System.Globalization.CultureInfo.InvariantCulture);
        var item=model.Items.Cast<ComboBoxItem>().FirstOrDefault(i=>(string)i.Tag==text);
        syncing=true;
        try {if(item==null){item=new ComboBoxItem {Content=text,Tag=text};model.Items.Add(item);}model.SelectedItem=item;}
        finally {syncing=false;}
    }
    internal void Refresh() {
        if(syncing)return;syncing=true;
        try {string value=(string)(model.SelectedItem as ComboBoxItem)?.Tag??"";Automatic.IsChecked=value.Length==0;Input.Text=value;Input.IsEnabled=value.Length!=0;Error.Text="";}
        finally {syncing=false;}
    }
    internal bool Valid=>Automatic.IsChecked==true||TryValue(Input.Text,min,max,integer,out _);
    internal static bool TryValue(string text,double min,double max,bool integer,out double value)=>double.TryParse(text,System.Globalization.NumberStyles.Float,System.Globalization.CultureInfo.InvariantCulture,out value)&&double.IsFinite(value)&&value>=min&&value<=max&&(!integer||value==Math.Truncate(value));
}
