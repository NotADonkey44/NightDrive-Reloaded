using System;
using System.Collections.Generic;
using System.Linq;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Media;

// Presentation only: preserve the actual controls and profile values. Everyday
// choices come first; advanced tuning stays accessible, including through search.
internal sealed class SettingsPage {
    internal readonly StackPanel View=new StackPanel();
    internal readonly TabControl Tabs=new TabControl();
    internal readonly TextBox Search=new TextBox {Margin=new Thickness(0,0,0,6)};
    internal readonly CheckBox Advanced=new CheckBox {Content="Show advanced tuning",Foreground=Brushes.LightGray,VerticalAlignment=VerticalAlignment.Center,Margin=new Thickness(12,0,0,6)};
    readonly TextBlock count=new TextBlock();
    readonly Window window;
    internal Func<string,string> InheritedValue;
    readonly Dictionary<string,StackPanel> groups=new();
    readonly Dictionary<string,WrapPanel> tiles=new();
    readonly Dictionary<string,TabItem> tabs=new();
    sealed class SettingRow {
        internal string Search,Group,Key;
        internal FrameworkElement Row;
        internal Border Card;
        internal TextBlock Details;
        internal bool Advanced;
        internal bool HasHelp;
        internal Func<bool> Configured;
    }
    readonly List<SettingRow> rows=new();
    readonly List<Action> inheritedRefresh=new();
    // Deliberate presentation priorities, not restrictions or runtime defaults.
    static readonly HashSet<string> Everyday=new(StringComparer.Ordinal) {
        "LARP_RESOLUTION","LARP_DISPLAY_MODE","console","LARP_HDR","LARP_UPSCALER","LARP_UPSCALER_SCALE",
        "LARP_NIGHTDRIVE_DISABLE_DXR","LARP_TEXTURE_DETAIL","LARP_SHARPENING","LARP_EXPOSURE","LARP_HDR_MAX_NITS","LARP_HDR_PAPER_WHITE",
        "LARP_FRAME_RATE","LARP_FRAME_GENERATION","LARP_FRAME_GENERATOR","LARP_REFLEX","LARP_NO_TEARING","LARP_PERF_OVERLAY",
        "--stream-budget","--card-budget","LARP_DSTORAGE_WORKERS","LARP_DSTORAGE_STAGING_MB","LARP_NIGHTDRIVE_MIPS_AHEAD_MIB",
        "LARP_PRELOAD_THREADS","pipeline-scope","play-pipeline-queue","LARP_FAST_DEFAULTS",
        "LARP_CONTROLS","LARP_PROMPTS","controller-backend","LARP_SKIP_BINK","LARP_SOUND_THREADS","LARP_SOUND_PACERS","LARP_XMA_PRIORITY",
        "title:directional_shadow_quality","title:global_illumination_quality","title:lighting_quality","title:local_shadow_quality",
        "title:reflection_quality","title:water_quality","title:particle_quality","title:volumetrics_quality",
        "title:motion_blur","title:motion_blur_scale","title:gamma","title:lod_scale","title:object_lod","title:grass_lod",
        "title:texture_streaming_quality","title:rt_directional_shadows","title:rt_local_shadows","title:rt_dynamic_shadows"
    };
    internal SettingsPage(Window window,string title,string description) {
        this.window=window;
        View.Children.Add(new TextBlock {Text=title,Style=(Style)window.Resources["Heading"]});
        View.Children.Add(new TextBlock {Text=description,Style=(Style)window.Resources["Hint"]});
        var toolbar=new Grid {Margin=new Thickness(0,6,0,4)};
        toolbar.ColumnDefinitions.Add(new ColumnDefinition());toolbar.ColumnDefinitions.Add(new ColumnDefinition {Width=GridLength.Auto});
        var searchBox=new Grid();searchBox.Children.Add(Search);
        var placeholder=new TextBlock {Text="Search settings…",Foreground=(Brush)window.Resources["Muted"],FontSize=13,Margin=new Thickness(12,7,0,6),IsHitTestVisible=false};searchBox.Children.Add(placeholder);
        Action watermark=()=>placeholder.Visibility=Search.Text.Length==0&&!Search.IsKeyboardFocusWithin?Visibility.Visible:Visibility.Collapsed;
        Search.GotKeyboardFocus+=(s,e)=>watermark();Search.LostKeyboardFocus+=(s,e)=>watermark();Search.TextChanged+=(s,e)=>watermark();
        Grid.SetColumn(Advanced,1);toolbar.Children.Add(searchBox);toolbar.Children.Add(Advanced);
        AutomationProperties.SetName(Search,"Search "+title+" settings");
        Search.ToolTip="Find settings by name, including advanced tuning.";
        Advanced.ToolTip="Show less-common and experimental controls. Your configured overrides remain visible even when this is off.";
        View.Children.Add(toolbar);count.Style=(Style)window.Resources["Hint"];count.Margin=new Thickness(0,0,0,8);View.Children.Add(count);
        Tabs.Style=(Style)System.Windows.Markup.XamlReader.Parse(@"<Style xmlns='http://schemas.microsoft.com/winfx/2006/xaml/presentation' TargetType='TabControl'>
          <Setter Property='Background' Value='Transparent'/><Setter Property='BorderThickness' Value='0'/>
          <Setter Property='Template'><Setter.Value><ControlTemplate TargetType='TabControl'><Grid><Grid.RowDefinitions><RowDefinition Height='Auto'/><RowDefinition/></Grid.RowDefinitions><Border Background='#0B1A21' CornerRadius='10' Padding='4' Margin='0,0,0,14'><TabPanel IsItemsHost='True'/></Border><ContentPresenter Grid.Row='1' ContentSource='SelectedContent'/></Grid></ControlTemplate></Setter.Value></Setter>
          <Setter Property='ItemContainerStyle'><Setter.Value><Style TargetType='TabItem'><Setter Property='Foreground' Value='#93AEB6'/><Setter Property='Padding' Value='12,9'/><Setter Property='Template'><Setter.Value><ControlTemplate TargetType='TabItem'><Border Name='Surface' Background='Transparent' CornerRadius='7' Padding='{TemplateBinding Padding}' Margin='2'><ContentPresenter ContentSource='Header'/></Border><ControlTemplate.Triggers><Trigger Property='IsSelected' Value='True'><Setter TargetName='Surface' Property='Background' Value='#234652'/><Setter Property='Foreground' Value='#F2FBFB'/></Trigger><Trigger Property='IsMouseOver' Value='True'><Setter TargetName='Surface' Property='Background' Value='#183540'/></Trigger><Trigger Property='IsKeyboardFocusWithin' Value='True'><Setter TargetName='Surface' Property='BorderBrush' Value='#3FCBB8'/><Setter TargetName='Surface' Property='BorderThickness' Value='1'/></Trigger></ControlTemplate.Triggers></ControlTemplate></Setter.Value></Setter></Style></Setter.Value></Setter>
        </Style>");Tabs.Margin=new Thickness(0,4,0,0);View.Children.Add(Tabs);
        Search.TextChanged+=(s,e)=>Filter();Advanced.Checked+=(s,e)=>Filter();Advanced.Unchecked+=(s,e)=>Filter();
        Tabs.SelectionChanged+=(s,e)=>{if(e.Source==Tabs)UpdateCount();};
    }
    internal StackPanel Group(string name) {
        if(groups.TryGetValue(name,out var existing))return existing;
        var body=new StackPanel();var layout=new WrapPanel {Margin=new Thickness(-6,8,-6,0),Orientation=Orientation.Horizontal};body.Children.Add(layout);
        var tab=new TabItem {Header=name,Content=body};AutomationProperties.SetName(tab,name+" settings");
        groups.Add(name,body);tiles.Add(name,layout);tabs.Add(name,tab);Tabs.Items.Add(tab);
        layout.SizeChanged+=(s,e)=>SizeCards(name);
        return body;
    }
    void SizeCards(string group) {
        var layout=tiles[group];double available=layout.ActualWidth;
        if(available<=0)return;
        int columns=Math.Max(1,(int)(available/310));
        double width=Math.Min(420,Math.Max(1,available/columns-12));
        foreach(var card in rows.Where(r=>r.Group==group&&r.Card.Visibility==Visibility.Visible))card.Card.Width=width;
    }
    internal void Add(string key,string label,string group,FrameworkElement row,string description) {
        if(row is not StackPanel stack||stack.Children.Count<2)throw new InvalidOperationException("Setting row has no control: "+key);
        var heading=stack.Children[0];var control=stack.Children[1];
        // Discard verbose inline descriptions, not the actual input or its model.
        stack.Children.Clear();stack.Margin=new Thickness(0);
        var titleBar=new DockPanel {LastChildFill=true,Margin=new Thickness(0,0,0,10)};
        var help=new Button {Content="?",Width=26,Height=26,Padding=new Thickness(0),Margin=new Thickness(8,0,0,0)};
        AutomationProperties.SetName(help,"About "+label);AutomationProperties.SetHelpText(help,"Show or hide help for this setting.");
        bool specificHelp=!string.IsNullOrWhiteSpace(description);
        DockPanel.SetDock(help,Dock.Right);if(specificHelp)titleBar.Children.Add(help);
        if(heading is TextBlock title) {title.Foreground=Brushes.WhiteSmoke;title.FontSize=14;title.FontWeight=FontWeights.SemiBold;title.TextWrapping=TextWrapping.Wrap;title.TextTrimming=TextTrimming.CharacterEllipsis;title.LineHeight=18;title.MaxHeight=36;title.ToolTip=label;title.Margin=new Thickness(0);title.VerticalAlignment=VerticalAlignment.Center;}
        titleBar.Children.Add(heading);stack.Children.Add(titleBar);
        if(control is FrameworkElement input){input.Margin=new Thickness(0);input.HorizontalAlignment=HorizontalAlignment.Stretch;}
        stack.Children.Add(control);
        var details=new TextBlock {Text=string.IsNullOrWhiteSpace(description)?"Changes apply on the next launch.":description,TextWrapping=TextWrapping.Wrap,Foreground=(Brush)window.Resources["Muted"],FontSize=12,Margin=new Thickness(0,10,0,0),Visibility=Visibility.Collapsed};
        stack.Children.Add(details);
        var tooltipBody=new StackPanel {MaxWidth=340};
        tooltipBody.Children.Add(new TextBlock {Text=label,FontWeight=FontWeights.SemiBold,Margin=new Thickness(0,0,0,6)});
        tooltipBody.Children.Add(new TextBlock {Text=details.Text,TextWrapping=TextWrapping.Wrap});
        tooltipBody.Children.Add(new TextBlock {Text=key,FontFamily=new FontFamily("Consolas"),FontSize=11,Margin=new Thickness(0,8,0,0),TextWrapping=TextWrapping.Wrap});
        help.ToolTip=new ToolTip {Content=tooltipBody};
        if(!specificHelp&&heading is FrameworkElement plainTitle)plainTitle.ToolTip=label+"\n"+key;
        help.Click+=(s,e)=>{details.Visibility=details.Visibility==Visibility.Visible?Visibility.Collapsed:Visibility.Visible;AutomationProperties.SetHelpText(help,details.Visibility==Visibility.Visible?"Hide setting help":"Show setting help");};
        var model=control as ComboBox??(control as SettingNumber)?.Model;
        void refreshInherited() {
            string inherited=InheritedValue?.Invoke(key)??SettingDefaults.Value(key)??(key.StartsWith("title:")?"Game default · no saved value":"Chosen when the game starts");
            if(model!=null&&model.Items[0] is ComboBoxItem first&&string.IsNullOrEmpty(first.Tag as string))first.Content=(key.StartsWith("title:")?"Keep · ":"Automatic · ")+inherited;
            if(control is SettingNumber number)number.SetInherited(inherited);
        }
        inheritedRefresh.Add(refreshInherited);refreshInherited();
        bool configured()=>model?.SelectedItem is ComboBoxItem item&&!string.IsNullOrEmpty(item.Tag as string);
        var card=new Border {Background=(Brush)window.Resources["CardFill"],BorderBrush=(Brush)window.Resources["CardLine"],BorderThickness=new Thickness(1),CornerRadius=new CornerRadius(10),Padding=new Thickness(14),Margin=new Thickness(6,0,6,12),VerticalAlignment=VerticalAlignment.Top,Child=stack};
        Group(group);tiles[group].Children.Add(card);
        rows.Add(new SettingRow {Key=key,Search=label+" "+key+" "+group+" "+description,Row=row,Card=card,Details=details,Group=group,Advanced=!Everyday.Contains(key),HasHelp=specificHelp,Configured=configured});
        if(model!=null)model.SelectionChanged+=(s,e)=>Filter();
        Filter();
    }
    internal void Filter() {
        string text=Search.Text.Trim();
        foreach(var row in rows) {
            bool match=row.Search.IndexOf(text,StringComparison.OrdinalIgnoreCase)>=0;
            bool show=match&&(text.Length!=0||Advanced.IsChecked==true||!row.Advanced||row.Configured());
            row.Card.Visibility=show?Visibility.Visible:Visibility.Collapsed;
            // Mirror visibility for the existing ownership/search assertions.
            row.Row.Visibility=row.Card.Visibility;
        }
        foreach(var pair in tabs) {
            bool extras=groups[pair.Key].Children.Count>1;
            pair.Value.Visibility=rows.Any(r=>r.Group==pair.Key&&r.Card.Visibility==Visibility.Visible)||(extras&&text.Length==0)?Visibility.Visible:Visibility.Collapsed;
        }
        if(Tabs.SelectedItem is not TabItem selected||selected.Visibility==Visibility.Collapsed)Tabs.SelectedItem=tabs.Values.FirstOrDefault(t=>t.Visibility==Visibility.Visible);
        foreach(var group in groups.Keys)SizeCards(group);
        UpdateCount();
    }
    void UpdateCount() {
        string group=(Tabs.SelectedItem as TabItem)?.Header as string;
        if(group==null) {count.Text="No matching settings. Clear the search or show advanced tuning.";return;}
        int shown=rows.Count(r=>r.Group==group&&r.Card.Visibility==Visibility.Visible);
        count.Text=group+(shown==0?"":" • "+shown+" "+(shown==1?"setting":"settings"))+(Search.Text.Trim().Length!=0?" • search includes advanced tuning":"");
    }
    internal int Count=>rows.Count;
    internal void RefreshInherited(){foreach(var refresh in inheritedRefresh)refresh();}
    internal static void TestPublicControls(Window window) {
        var page=new SettingsPage(window,"Audio","Audio settings");
        var numberModel=new ComboBox();numberModel.Items.Add(new ComboBoxItem {Tag="",Content="Automatic"});numberModel.SelectedIndex=0;
        var number=new SettingNumber(numberModel,-24,24,false,()=>{});var row=new StackPanel();row.Children.Add(new TextBlock {Text="Haptics gain"});row.Children.Add(number);
        page.Add("LARP_HAPTICS_GAIN_DB","Haptics gain","Mixing",row,"");
        if(((DockPanel)row.Children[0]).Children.OfType<Button>().Any())throw new Exception("An undescribed setting has a help button.");
        if(!Equals(((ComboBoxItem)numberModel.Items[0]).Content,"Automatic · 8 dB"))throw new Exception("Inherited value is not resolved on a public control.");
        page.InheritedValue=k=>"12 dB (saved in-game)";page.RefreshInherited();
        if(!Equals(((ComboBoxItem)numberModel.Items[0]).Tag,""))throw new Exception("Displaying a saved value created a profile override.");
        number.Automatic.IsChecked=false;number.Input.Text="9";page.RefreshInherited();
        if(number.Input.Text!="9"||((ComboBoxItem)numberModel.SelectedItem).Tag as string!="9")throw new Exception("Refreshing inherited values changed an explicit choice.");
        var helpModel=new ComboBox();helpModel.Items.Add(new ComboBoxItem {Content="Automatic",Tag=""});helpModel.SelectedIndex=0;
        var described=new StackPanel();described.Children.Add(new TextBlock {Text="Audio scheduling"});described.Children.Add(helpModel);
        page.Add("test:help","Audio scheduling","Mixing",described,"Helps audio meet playback deadlines.");
        var help=((DockPanel)described.Children[0]).Children.OfType<Button>().Single();
        foreach(string text in new[]{page.Search.ToolTip as string??"",AutomationProperties.GetHelpText(help)})
            if(new[]{"technical key","runtime key","technical name"}.Any(term=>text.Contains(term,StringComparison.OrdinalIgnoreCase)))throw new Exception("Settings search or accessible help contains unnecessary implementation terms.");
        page.TestPresentation();
    }
    internal void TestSearch() {
        if(rows.Count==0)return;
        bool old=Advanced.IsChecked==true;Advanced.IsChecked=true;
        Search.Text="no-such-setting-xyz";if(rows.Any(r=>r.Row.Visibility==Visibility.Visible))throw new Exception("Settings search did not filter controls.");
        Search.Text="";if(rows.Any(r=>r.Row.Visibility!=Visibility.Visible)||Tabs.SelectedItem==null)throw new Exception("Settings search did not restore controls and selection.");
        Advanced.IsChecked=false;var advanced=rows.FirstOrDefault(r=>r.Advanced);
        if(advanced!=null){Search.Text=advanced.Key;if(advanced.Card.Visibility!=Visibility.Visible)throw new Exception("Search cannot find an advanced setting.");Search.Text="";}
        Advanced.IsChecked=old;
    }
    internal void TestPresentation() {
        foreach(var row in rows) {
            if(row.Details.Visibility!=Visibility.Collapsed)throw new Exception("Setting help is expanded by default.");
            if(((StackPanel)row.Row).Children.OfType<TextBlock>().Any(t=>t.Text==row.Key))throw new Exception("Technical setting name is visible outside help.");
            var help=((DockPanel)((StackPanel)row.Row).Children[0]).Children.OfType<Button>().SingleOrDefault();
            if((help!=null)!=row.HasHelp)throw new Exception("Help button does not match the available description.");
            if(help==null)continue;
            help.RaiseEvent(new RoutedEventArgs(Button.ClickEvent));if(row.Details.Visibility!=Visibility.Visible)throw new Exception("Setting help cannot be expanded.");
            help.RaiseEvent(new RoutedEventArgs(Button.ClickEvent));if(row.Details.Visibility!=Visibility.Collapsed)throw new Exception("Setting help cannot be dismissed.");
        }
        bool old=Advanced.IsChecked==true;Advanced.IsChecked=true;
        foreach(var group in groups.Keys){var body=groups[group];body.Measure(new Size(720,double.PositiveInfinity));body.Arrange(new Rect(0,0,720,body.DesiredSize.Height));body.UpdateLayout();SizeCards(group);body.Measure(new Size(720,double.PositiveInfinity));body.Arrange(new Rect(0,0,720,body.DesiredSize.Height));body.UpdateLayout();
            foreach(var row in rows.Where(r=>r.Group==group)){
                if(row.Card.ActualWidth>420||row.Card.ActualWidth<250)throw new Exception("Setting cards did not adapt to normal width.");
                if(((StackPanel)row.Row).Children[1] is ComboBox&&row.Card.ActualHeight>155)throw new Exception("Compact setting card is unexpectedly tall.");
            }
        }
        Advanced.IsChecked=old;
    }
}

// The combo is the existing profile model only. Users edit a bounded number
// with a default toggle and +/- buttons; invalid text never overwrites it.
internal sealed class SettingNumber : StackPanel {
    internal readonly TextBox Input=new TextBox {MinWidth=32,Margin=new Thickness(0,0,6,0)};
    internal readonly CheckBox Automatic=new CheckBox {Content="Automatic",Margin=new Thickness(0,4,0,8)};
    internal readonly TextBlock Error=new TextBlock {TextWrapping=TextWrapping.Wrap};
    readonly ComboBox model;readonly double min,max;readonly bool integer;bool syncing;
    string inherited="Automatic — determined at launch";
    readonly TextBlock inheritedText=new TextBlock {Foreground=Brushes.LightGray,FontSize=12,TextWrapping=TextWrapping.Wrap,Margin=new Thickness(10,7,28,7),IsHitTestVisible=false};
    internal ComboBox Model=>model;
    internal SettingNumber(ComboBox model,double min,double max,bool integer,Action edited) {
        this.model=model;this.min=min;this.max=max;this.integer=integer;
        Automatic.Foreground=Brushes.LightGray;
        Children.Add(Automatic);
        var field=new Grid();field.ColumnDefinitions.Add(new ColumnDefinition());field.ColumnDefinitions.Add(new ColumnDefinition {Width=new GridLength(26)});
        Input.BorderThickness=new Thickness(0);Input.Background=Brushes.Transparent;Input.Padding=new Thickness(10,6,0,6);Input.Margin=new Thickness(0);
        field.Children.Add(Input);field.Children.Add(inheritedText);Grid.SetColumnSpan(inheritedText,2);
        var buttons=new Grid();buttons.RowDefinitions.Add(new RowDefinition());buttons.RowDefinitions.Add(new RowDefinition());Grid.SetColumn(buttons,1);
        var arrowTemplate=(ControlTemplate)System.Windows.Markup.XamlReader.Parse(@"<ControlTemplate xmlns='http://schemas.microsoft.com/winfx/2006/xaml/presentation' TargetType='RepeatButton'><Border Name='Surface' Background='Transparent' CornerRadius='4'><ContentPresenter HorizontalAlignment='Center' VerticalAlignment='Center'/></Border><ControlTemplate.Triggers><Trigger Property='IsMouseOver' Value='True'><Setter TargetName='Surface' Property='Background' Value='#234652'/></Trigger><Trigger Property='IsPressed' Value='True'><Setter TargetName='Surface' Property='Background' Value='#326272'/></Trigger></ControlTemplate.Triggers></ControlTemplate>");
        int index=0;foreach(int delta in new[]{1,-1}) {var button=new System.Windows.Controls.Primitives.RepeatButton {Template=arrowTemplate,Content=delta>0?"▴":"▾",Foreground=Brushes.LightGray,Background=Brushes.Transparent,BorderThickness=new Thickness(0),Padding=new Thickness(0),Focusable=false,Delay=400,Interval=100};Grid.SetRow(button,index++);AutomationProperties.SetName(button,delta>0?"Increase value":"Decrease value");button.Click+=(s,e)=>Step(delta);buttons.Children.Add(button);}
        field.Children.Add(buttons);var outline=new Border {Background=new SolidColorBrush(Color.FromRgb(11,26,33)),BorderBrush=new SolidColorBrush(Color.FromRgb(39,70,82)),BorderThickness=new Thickness(1),CornerRadius=new CornerRadius(8),Child=field};
        Input.IsKeyboardFocusWithinChanged+=(s,e)=>{outline.BorderBrush=Input.IsKeyboardFocusWithin?new SolidColorBrush(Color.FromRgb(63,203,184)):new SolidColorBrush(Color.FromRgb(39,70,82));UpdatePlaceholder();};
        Input.PreviewKeyDown+=(s,e)=>{if(e.Key==System.Windows.Input.Key.Up||e.Key==System.Windows.Input.Key.Down){Step(e.Key==System.Windows.Input.Key.Up?1:-1);e.Handled=true;}};
        Children.Add(outline);Children.Add(Error);
        Error.Foreground=Brushes.OrangeRed;
        Input.ToolTip=(integer?"Whole number":"Number")+" from "+min+" to "+max+". Type a value or use the arrows. Select Automatic to let Night Drive choose.";
        Automatic.Checked+=(s,e)=>{if(!syncing){model.SelectedIndex=0;Refresh();edited();}};
        Automatic.Unchecked+=(s,e)=>{if(!syncing){Input.IsEnabled=true;Commit();}};
        Input.TextChanged+=(s,e)=>{UpdatePlaceholder();if(!syncing)Commit();};model.SelectionChanged+=(s,e)=>Refresh();Refresh();
    }
    void Step(int delta) {
        double value=double.TryParse(Input.Text,System.Globalization.NumberStyles.Float,System.Globalization.CultureInfo.InvariantCulture,out var v)?v:min;
        if(Automatic.IsChecked==true) {var match=System.Text.RegularExpressions.Regex.Match(inherited,@"-?\d+(?:\.\d+)?");if(match.Success&&double.TryParse(match.Value,System.Globalization.NumberStyles.Float,System.Globalization.CultureInfo.InvariantCulture,out var d))value=Math.Clamp(d,min,max);}
        double step=integer||max-min>10?1:0.1;Automatic.IsChecked=false;Input.Text=Math.Round(Math.Clamp(value+delta*step,min,max),8).ToString(System.Globalization.CultureInfo.InvariantCulture);
    }
    void UpdatePlaceholder()=>inheritedText.Visibility=Input.Text.Length==0&&!Input.IsKeyboardFocusWithin?Visibility.Visible:Visibility.Collapsed;
    internal void SetInherited(string value) {inherited=value;Automatic.Content="Automatic";inheritedText.Text=value;if(Automatic.IsChecked==true)Refresh();else UpdatePlaceholder();}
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
        try {string value=(string)(model.SelectedItem as ComboBoxItem)?.Tag??"";Automatic.IsChecked=value.Length==0;Input.Text=value;Input.IsEnabled=value.Length!=0;UpdatePlaceholder();Error.Text="";}
        finally {syncing=false;}
    }
    internal bool Valid=>Automatic.IsChecked==true||TryValue(Input.Text,min,max,integer,out _);
    internal static void TestIntegratedInput() {
        var model=new ComboBox();model.Items.Add(new ComboBoxItem {Tag="",Content="Automatic"});model.SelectedIndex=0;
        var editor=new SettingNumber(model,-24,24,false,()=>{});editor.SetInherited("0 dB");
        if(editor.inheritedText.Text!="0 dB"||editor.inheritedText.Visibility!=Visibility.Visible)throw new Exception("Inherited number is not displayed.");
        editor.Step(1);if((string)((ComboBoxItem)model.SelectedItem).Tag!="1")throw new Exception("Number stepper did not start at the inherited value.");
        if(editor.inheritedText.Visibility!=Visibility.Collapsed)throw new Exception("Placeholder covers an entered value.");
        editor.Input.Text="bad";editor.SetInherited("0 dB");if(editor.Input.Text!="bad"||editor.Valid)throw new Exception("Inherited refresh discarded an invalid edit.");
        if(editor.inheritedText.Visibility!=Visibility.Collapsed)throw new Exception("Placeholder covers invalid typed text.");
        editor.Input.Text="-";if(editor.inheritedText.Visibility!=Visibility.Collapsed)throw new Exception("Placeholder covers an unfinished number.");
        editor.Input.Text="-1";if(editor.inheritedText.Visibility!=Visibility.Collapsed||!editor.Valid)throw new Exception("Placeholder covers a negative value.");
        editor.Input.Text="";if(editor.inheritedText.Visibility!=Visibility.Visible)throw new Exception("Empty number field has no placeholder.");
        editor.Automatic.IsChecked=true;if((string)((ComboBoxItem)model.SelectedItem).Tag!="")throw new Exception("Automatic number became an explicit override.");
    }
    internal static bool TryValue(string text,double min,double max,bool integer,out double value)=>double.TryParse(text,System.Globalization.NumberStyles.Float,System.Globalization.CultureInfo.InvariantCulture,out value)&&double.IsFinite(value)&&value>=min&&value<=max&&(!integer||value==Math.Truncate(value));
}
