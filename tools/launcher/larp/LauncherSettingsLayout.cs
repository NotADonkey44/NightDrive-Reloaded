using System;
using System.Collections.Generic;
using System.Linq;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Media;

internal sealed partial class LarpLauncher {
    internal const int GraphicsTab=6,AudioTab=7,PerformanceTab=8;
    readonly Dictionary<string,SettingsPage> settingPages=new();
    readonly Dictionary<string,FrameworkElement> settingRows=new();
    readonly Dictionary<string,SettingNumber> numberEditors=new();
    readonly Dictionary<string,(double Min,double Max,bool Integer)> extraNumbers=new();
    void ReworkSettingsLayout() {
        // Keep stable page identifiers for Controls, Mods and Activity. Order the
        // rail independently so inserting a page cannot redirect job output.
        var navParent=(Panel)Find<Button>("Nav0").Parent;
        var pageParent=(Panel)Find<StackPanel>("Page0").Parent;
        foreach(var item in new[]{(GraphicsTab,"Graphics"),(AudioTab,"Audio"),(PerformanceTab,"Performance")}) {
            var nav=new Button {Name="Nav"+item.Item1,Content=item.Item2,Style=(Style)view.Resources["Nav"]};
            view.RegisterName(nav.Name,nav);navParent.Children.Add(nav);
            var host=new StackPanel {Name="Page"+item.Item1,Visibility=Visibility.Collapsed};view.RegisterName(host.Name,host);pageParent.Children.Add(host);
            var page=new SettingsPage(view,item.Item2,item.Item2=="Graphics"?"Adjust display and image quality. Changes apply the next time you play.":item.Item2=="Audio"?"Adjust audio and controller effects, or collect diagnostics. Automatic uses the recommended settings.":"Adjust frame pacing, memory and background work. Advanced options can affect stability.");
            page.InheritedValue=InheritedSettingValue;settingPages.Add(item.Item2,page);host.Children.Add(page.View);
            var profileTools=new WrapPanel();Button(profileTools,"Save profile…",()=>TransferProfile(false));Button(profileTools,"Load profile…",()=>TransferProfile(true));
            if(item.Item2=="Graphics")Button(profileTools,"Import in-game graphics",()=>{
                string file=TitleSettingsFile.PathFor(game.Text.Trim(),Session());var values=TitleSettingsFile.Read(file).ToArray();
                if(values.Length==0)throw new System.IO.IOException("No recognized in-game graphics settings have been saved for this title yet.");
                ApplySettings(new System.Xml.Linq.XElement("profile",values.Select(e=>new System.Xml.Linq.XElement("setting",new System.Xml.Linq.XAttribute("key",e.Key),e.Value))));SettingsEdited();status.Text="Imported "+values.Length+" in-game graphics settings. Apply to keep them in this profile.";
            });page.View.Children.Insert(2,profileTools);
        }
        var launcherPage=new SettingsPage(view,"Launcher","Profiles and input preferences. Graphics, audio and performance have their own pages.");
        launcherPage.InheritedValue=InheritedSettingValue;
        settingPages.Add("Launcher",launcherPage);
        // Move every existing setting once, retaining its exact control, binding,
        // keys, values and preset semantics. Remove abandoned cards afterwards.
        foreach(var pair in choices.ToArray()) {
            if(PageFor(pair.Key)=="Mods")continue;
            var model=pair.Value;var parent=model.Parent as Panel;
            if(parent==null)throw new InvalidOperationException("Setting has no source panel: "+pair.Key);
            int index=parent.Children.IndexOf(model);var label=index>0?parent.Children[index-1] as TextBlock:null;
            parent.Children.Remove(model);if(label!=null)parent.Children.Remove(label);
            var row=new StackPanel {Margin=new Thickness(0,0,0,8)};
            if(label!=null)row.Children.Add(label);
            if(numericChoices.TryGetValue(pair.Key,out var spec)) {
                if(label!=null&&spec.Unit.Trim().Length>0)label.Text=titles[pair.Key]+" ("+spec.Unit.Trim()+")";
                var editor=new SettingNumber(model,spec.Min,spec.Max,true,SettingsEdited);System.Windows.Automation.AutomationProperties.SetName(editor.Input,titles[pair.Key]);System.Windows.Automation.AutomationProperties.SetName(editor.Automatic,titles[pair.Key]+" automatic");numberEditors[pair.Key]=editor;row.Children.Add(editor);
            } else row.Children.Add(model);
            string page=PageFor(pair.Key),group=GroupFor(pair.Key,page);
            settingRows.Add(pair.Key,row);settingPages[page].Add(pair.Key,titles[pair.Key],group,row,model.ToolTip as string??"");
        }
        // Profiles remain one coherent surface, not buried under Play.
        var profiles=launcherPage.Group("Profiles");
        var oldProfiles=(Panel)preset.Parent;oldProfiles.Children.Remove(preset);profiles.Children.Add(new TextBlock {Text="Quick presets",Style=(Style)view.Resources["Section"]});profiles.Children.Add(preset);
        oldProfiles.Children.Remove(activePresetLabel);profiles.Children.Add(activePresetLabel);
        foreach(var panel in oldProfiles.Children.OfType<WrapPanel>().ToArray()){oldProfiles.Children.Remove(panel);profiles.Children.Add(panel);}
        var tuning=Find<Expander>("PlayTuning");var tuningCard=(Border)tuning.Parent;var toolGrid=(Grid)tuningCard.Parent;toolGrid.Children.Remove(tuningCard);
        // Saves occupy the full bottom width; no hidden Play settings survive.
        foreach(FrameworkElement child in toolGrid.Children){Grid.SetColumn(child,0);Grid.SetColumnSpan(child,2);Grid.SetRow(child,0);}
        // Keep non-setting input actions when removing the old Settings cards.
        var oldSettings=Find<StackPanel>("Page2");
        foreach(var panel in Descendants(oldSettings).OfType<WrapPanel>().Where(p=>p.Children.OfType<Button>().Any(b=>Equals(b.Content,"Import larp bindings…"))).ToArray()) {
            ((Panel)panel.Parent).Children.Remove(panel);launcherPage.Group("Input").Children.Add(panel);
        }
        oldSettings.Children.Clear();oldSettings.Children.Add(launcherPage.View);
        if(heapCard!=null) {
            if(heapCard.Parent is Panel hp)hp.Children.Remove(heapCard);
            settingPages["Performance"].Group("Driver").Children.Add(heapCard);
        }
        var actions=new WrapPanel();Button(actions,"Apply settings",()=>ApplySettings(true));
        Button(actions,"Restore Quality…",()=>{if(!ConfirmDiscard("Quality defaults"))return;Defaults(false);SaveProfile();status.Text="Quality defaults restored. Mod choices and cache location kept.";});profiles.Children.Add(actions);
        settingPages["Performance"].Group("GPU submission").Children.Add(new TextBlock {Text="Automatic uses the recommended settings. After a crash, Night Drive may temporarily use safer settings.",Style=(Style)view.Resources["Hint"]});
        // Build source-grounded extra controls; unset means no environment override.
        RuntimeSettingsCatalog.Validate();
        foreach(var entry in RuntimeSettingsCatalog.Entries) {
            if(choices.ContainsKey(entry.Key))throw new InvalidOperationException("Duplicate setting: "+entry.Key);
            var row=new StackPanel {Margin=new Thickness(0,0,0,8)};form=row;
            if(entry.Min.HasValue) {
                Choice(entry.Key,entry.Label,"Automatic|");
                var model=choices[entry.Key];row.Children.Remove(model);
                var editor=new SettingNumber(model,entry.Min.Value,entry.Max.Value,entry.Integer,SettingsEdited);
                System.Windows.Automation.AutomationProperties.SetName(editor.Input,entry.Label);System.Windows.Automation.AutomationProperties.SetName(editor.Automatic,entry.Label+" automatic");
                numberEditors.Add(entry.Key,editor);extraNumbers.Add(entry.Key,(entry.Min.Value,entry.Max.Value,entry.Integer));row.Children.Add(editor);
            } else Choice(entry.Key,entry.Label,entry.Options);
            // Retain the profile model for older configurations, but do not offer
            // a diagnostics-only feature that this packaged runtime cannot use.
            if(entry.Key=="LARP_DSTORAGE_CACHE_CHECK")continue;
            choices[entry.Key].ToolTip=entry.Description;
            row.Children.Add(new TextBlock {Text=entry.Description,Style=(Style)view.Resources["Hint"]});
            settingRows.Add(entry.Key,row);settingPages[entry.Page].Add(entry.Key,entry.Label,entry.Group=="Textures & memory"?"Textures & detail":entry.Group,row,entry.Description);
        }
        TitleSettingsCatalog.Validate();
        foreach(var entry in TitleSettingsCatalog.Entries) {
            var row=new StackPanel {Margin=new Thickness(0,0,0,8)};form=row;Choice(entry.Key,entry.Label,entry.Options);
            choices[entry.Key].ToolTip=entry.Description;row.Children.Add(new TextBlock {Text=entry.Description,Style=(Style)view.Resources["Hint"]});
            settingRows.Add(entry.Key,row);settingPages["Graphics"].Add(entry.Key,entry.Label,entry.Group,row,entry.Description);
        }
        Find<Button>("Nav2").Content="Launcher";
        choices["LARP_FAST_DEFAULTS"].SelectionChanged+=(s,e)=>RefreshInheritedSettings();
        Find<Button>("Nav1").Content="Preparation";
        var prepActions=new WrapPanel();Button(prepActions,"Compilation settings",()=>Navigate(PerformanceTab));Find<StackPanel>("Page1").Children.Insert(2,prepActions);
        foreach(int i in new[]{0,6,7,8,1,5,3,2,4}) {var nav=Find<Button>("Nav"+i);navParent.Children.Remove(nav);navParent.Children.Add(nav);}
        // A long rail must remain usable on small displays above the pinned build badge.
        if(navParent.Parent is Panel rail){int at=rail.Children.IndexOf(navParent);rail.Children.Remove(navParent);rail.Children.Insert(at,new ScrollViewer {Content=navParent,VerticalScrollBarVisibility=ScrollBarVisibility.Auto,HorizontalScrollBarVisibility=ScrollBarVisibility.Disabled});}
    }
    static IEnumerable<DependencyObject> Descendants(DependencyObject parent) {
        for(int i=0;i<VisualTreeHelper.GetChildrenCount(parent);i++) {
            var child=VisualTreeHelper.GetChild(parent,i);yield return child;
            foreach(var nested in Descendants(child))yield return nested;
        }
    }
    string inheritedTitleFile="";Dictionary<string,string> inheritedTitleValues=new();
    string inheritedLogFile="";Dictionary<string,string> inheritedRuntimeValues=new();
    string InheritedSettingValue(string key) {
        string savedKey=key.StartsWith("title:")?key.Substring(6):TitleSettingsCatalog.FileKey(key);
        if(savedKey!=null) {
            string file="";try {if(GameLocation.Valid(game.Text.Trim()))file=TitleSettingsFile.PathFor(game.Text.Trim(),Session());}catch(System.IO.IOException){}catch(System.Xml.XmlException){}catch(UnauthorizedAccessException){}
            if(file!=inheritedTitleFile){inheritedTitleFile=file;inheritedTitleValues=new();
                try {if(file.Length>0){inheritedTitleValues=TitleSettingsFile.ReadRaw(file);foreach(var item in TitleSettingsFile.Read(file))inheritedTitleValues[item.Key.Substring(6)]=item.Value;}}catch(System.IO.IOException){}catch(UnauthorizedAccessException){}
            }
            if(inheritedTitleValues.TryGetValue(savedKey,out var value)&&value!="default")return value+" (saved in-game)";
            if(key.StartsWith("title:"))return "Game default · no saved value";
        }
        if(!key.StartsWith("title:",StringComparison.Ordinal)) {
            string sourceDefault=SettingDefaults.Value(key);if(sourceDefault!=null) {
                if(SettingDefaults.FastPolicy(key))return choices.TryGetValue("LARP_FAST_DEFAULTS",out var fast)&&fast.SelectedItem is ComboBoxItem selected&&selected.Tag as string=="0"?"Determined at launch · fast defaults off":sourceDefault+" (normal launch)";
                return sourceDefault;
            }
            string log="";try {if(GameLocation.Valid(game.Text.Trim()))log=System.IO.Path.Combine(Session(),"play.log");}catch(System.IO.IOException){}
            if(log!=inheritedLogFile){inheritedLogFile=log;inheritedRuntimeValues=new();
                try {if(System.IO.File.Exists(log))foreach(string line in System.IO.File.ReadLines(log).Take(120)) {
                    if(!line.StartsWith("performance ",StringComparison.Ordinal))continue;
                    foreach(System.Text.RegularExpressions.Match match in System.Text.RegularExpressions.Regex.Matches(line,@"\b(LARP_[A-Z0-9_]+)=([^\s]+)"))inheritedRuntimeValues[match.Groups[1].Value]=match.Groups[2].Value;
                }}catch(System.IO.IOException){}
            }
            return inheritedRuntimeValues.TryGetValue(key,out var observed)?"Last run: "+observed+" (may change)":null;
        }
        return "Game default · no saved value";
    }
    void RefreshInheritedSettings(){inheritedTitleFile="";inheritedLogFile="";foreach(var page in settingPages.Values)page.RefreshInherited();}
    static bool LogicallyInside(DependencyObject node,DependencyObject parent) {
        for(var current=node;current!=null;current=LogicalTreeHelper.GetParent(current))if(current==parent)return true;
        return false;
    }
    static string PageFor(string key) {
        if(key.StartsWith("title:",StringComparison.Ordinal))return "Graphics";
        if(key==AudioDeliveryCapture.Choice||key=="LARP_AUDIO_DIAGNOSTICS")return "Audio";
        if(new[]{"LARP_CONTROLS","LARP_PROMPTS","controller-backend","LARP_SKIP_BINK",NativeModsSwitch,ViseChoice}.Contains(key))return key==NativeModsSwitch||key==ViseChoice?"Mods":"Launcher";
        if(new[]{"LARP_RESOLUTION","LARP_DISPLAY_MODE","LARP_HDR","LARP_UPSCALER","LARP_UPSCALER_SCALE","console","LARP_NIGHTDRIVE_DISABLE_DXR","LARP_TEXTURE_DETAIL"}.Contains(key))return "Graphics";
        return "Performance";
    }
    static string GroupFor(string key,string page) {
        if(page=="Graphics")return new[]{"LARP_RESOLUTION","LARP_DISPLAY_MODE","LARP_HDR","console"}.Contains(key)?"Display":key=="LARP_TEXTURE_DETAIL"?"Textures & detail":key=="LARP_NIGHTDRIVE_DISABLE_DXR"?"Ray tracing":"Upscaling";
        if(page=="Launcher")return key=="LARP_SKIP_BINK"?"Startup":"Input";
        if(page=="Audio")return "Diagnostics";
        if(key=="LARP_FRAME_GENERATION"||key=="LARP_FRAME_GENERATOR")return "Frame generation";
        if(key.Contains("FRAME")||key=="LARP_REFLEX"||key=="LARP_NO_TEARING"||key=="LARP_PERF_OVERLAY")return "Frame pacing";
        if(key.Contains("MIPS")||key.Contains("DSTORAGE")||key.Contains("budget")||key.Contains("RESIDENCY")||key.Contains("TEXTURE_AT")||key=="LARP_BYTE_VIEWS")return "Memory & streaming";
        if(key.Contains("PIPELINE")||key==PlayPipelineQueue||key=="pipeline-scope"||key=="LARP_PRELOAD_THREADS")return "Compilation";
        return "Diagnostics";
    }
    void ValidateNumberEdits() {
        var invalid=numberEditors.FirstOrDefault(pair=>!pair.Value.Valid);
        if(invalid.Key!=null)throw new InvalidOperationException("Correct the number for "+titles[invalid.Key]+" before applying or launching.");
    }
    void RestoreExtraNumber(string key,string value) {
        var spec=extraNumbers[key];if(value==""){Set(key,"");return;}
        if(!SettingNumber.TryValue(value,spec.Min,spec.Max,spec.Integer,out var number)){Set(key,"");return;}
        string text=number.ToString(System.Globalization.CultureInfo.InvariantCulture);var model=choices[key];
        var item=model.Items.Cast<ComboBoxItem>().FirstOrDefault(x=>(string)x.Tag==text);
        if(item==null){item=new ComboBoxItem {Content=text,Tag=text};model.Items.Add(item);}model.SelectedItem=item;
    }
    void TestSettingsPages() {
        RuntimeSettingsCatalog.Validate();
        if(SettingsSearchHint.Contains("larp",StringComparison.OrdinalIgnoreCase)||SettingsSearchHint.Contains("Runtime default",StringComparison.OrdinalIgnoreCase)||!SettingsSearchHint.Contains("Automatic"))throw new Exception("Settings hint is inconsistent with the displayed choices.");
        foreach(var model in choices.Values)foreach(ComboBoxItem item in model.Items)if((item.Content as string??"").Contains("Runtime default",StringComparison.OrdinalIgnoreCase))throw new Exception("A settings choice still uses an obsolete label.");
        foreach(var model in choices.Values)foreach(ComboBoxItem item in model.Items)if((item.Content as string??"").Contains("Title default",StringComparison.OrdinalIgnoreCase))throw new Exception("A settings choice still uses an obsolete game-default label.");
        if(settingRows.ContainsKey("LARP_DSTORAGE_CACHE_CHECK")||!choices.ContainsKey("LARP_DSTORAGE_CACHE_CHECK"))throw new Exception("Unavailable diagnostics must remain profile-compatible but not visible.");
        if(LogicallyInside(choices["LARP_DSTORAGE_CACHE_CHECK"],settingPages["Performance"].View))throw new Exception("Unavailable diagnostics are attached to the public page.");
        SettingNumber.TestIntegratedInput();
        SettingsPage.TestPublicControls(view);
        var publicCopy=RuntimeSettingsCatalog.Entries.SelectMany(e=>new[]{e.Label,e.Description,e.Group}.Concat(e.Options.Select(o=>o.Split('|')[0])))
            .Concat(TitleSettingsCatalog.Entries.SelectMany(e=>new[]{e.Label,e.Description,e.Group}.Concat(e.Options.Select(o=>o.Split('|')[0]))))
            .Concat(choices.Values.SelectMany(c=>c.Items.Cast<ComboBoxItem>().Select(i=>i.Content as string??"")))
            .Append(SettingsSearchHint);
        foreach(string text in publicCopy) {
            if(new[]{"upstream","the parser","the reader","integrated arrows","untested","raw settings",".dll","pipeline blobs","pipeline worker stack","quad-mask","Ã","â€“"}.Any(word=>text.Contains(word,StringComparison.OrdinalIgnoreCase)))throw new Exception("Player-facing settings contain development commentary: "+text);
        }
        if(RuntimeSettingsCatalog.Entries.Any(e=>SettingDefaults.Value(e.Key)==null)||SettingDefaults.Value("LARP_HAPTICS_GAIN_DB")!="8 dB")throw new Exception("Runtime defaults lack verified display values.");
        var presentationValues=Snapshot();
        foreach(var page in settingPages.Values)page.TestSearch();
        foreach(var page in settingPages.Values)page.TestPresentation();
        if(Snapshot().Any(x=>x.Value!=presentationValues[x.Key]))throw new Exception("Presentation controls changed profile values.");
        foreach(var pair in settingRows) {
            string target=PageFor(pair.Key);var entry=RuntimeSettingsCatalog.Entries.FirstOrDefault(e=>e.Key==pair.Key);if(entry!=null)target=entry.Page;
            if(target=="Mods")continue;
            if(!LogicallyInside(pair.Value,settingPages[target].View))throw new Exception("Setting is on the wrong page: "+pair.Key);
            if(pair.Value.IsDescendantOf(Find<StackPanel>("Page0")))throw new Exception("Play still contains settings: "+pair.Key);
        }
        if(SettingNumber.TryValue("NaN",0,100,false,out _)||SettingNumber.TryValue("1.5",0,100,true,out _)||SettingNumber.TryValue("101",0,100,true,out _))throw new Exception("Numeric validation accepts invalid input.");
        var before=Snapshot();
        foreach(var e in RuntimeSettingsCatalog.Entries) {
            string value=e.Min.HasValue?e.Min.Value.ToString(System.Globalization.CultureInfo.InvariantCulture):e.Options.Last().Split('|')[1];
            ApplySettings(new System.Xml.Linq.XElement("profile",new System.Xml.Linq.XElement("setting",new System.Xml.Linq.XAttribute("key",e.Key),value)));
            if(Get(e.Key)!=value)throw new Exception("New setting failed round trip: "+e.Key);
        }
        ApplySettings(new System.Xml.Linq.XElement("profile",before.Select(e=>new System.Xml.Linq.XElement("setting",new System.Xml.Linq.XAttribute("key",e.Key),e.Value))));
        if(Snapshot().Any(x=>x.Value!=before[x.Key]))throw new Exception("Settings round trip changed choices.");
        foreach(var page in settingPages.Values) {
            foreach(TabItem tab in page.Tabs.Items){page.Tabs.SelectedItem=tab;page.View.Measure(new Size(720,double.PositiveInfinity));page.View.Arrange(new Rect(0,0,720,page.View.DesiredSize.Height));page.View.UpdateLayout();
                if(page.Tabs.DesiredSize.Width>721)throw new Exception("Settings group overflows normal width: "+tab.Header);}
        }
    }
    void TestSettingPlans() {
        var before=Snapshot();
        try {
            foreach(string label in new[]{"Title default","Game default"}) {
                Set("LARP_RESOLUTION","4k");ApplyLegacy(new System.Xml.Linq.XElement("profile",new System.Xml.Linq.XElement("res",label)));
                if(Get("LARP_RESOLUTION")!="")throw new Exception("Game-default selection did not preserve legacy profile compatibility.");
            }
            foreach(var e in RuntimeSettingsCatalog.Entries) {
                string value=e.Min.HasValue?e.Min.Value.ToString(System.Globalization.CultureInfo.InvariantCulture):e.Options.Last().Split('|')[1];
                ApplySettings(new System.Xml.Linq.XElement("profile",new System.Xml.Linq.XElement("setting",new System.Xml.Linq.XAttribute("key",e.Key),value)));
                if(Env.Of(Plan(false),e.Key)!=value||Env.Of(Plan(true),e.Key)!=value)throw new Exception("Setting did not reach runtime and preparation: "+e.Key);
                Set(e.Key,"");
            }
            foreach(var e in TitleSettingsCatalog.Entries) {
                string value=e.Options.Last().Split('|')[1];Set(e.Key,value);
                var saved=new System.Xml.Linq.XElement("profile",Settings());Set(e.Key,"");ApplySettings(saved);
                if(Get(e.Key)!=value||!Env.Of(Plan(false),"NIGHTDRIVE_TITLE_SETTINGS").Contains(e.Key+"="+value))throw new Exception("Title setting failed profile/plan round trip: "+e.Key);
                Set(e.Key,"");
            }
            var numeric=numberEditors.First();string old=Get(numeric.Key);numeric.Value.Automatic.IsChecked=false;numeric.Value.Input.Text="NaN";
            if(numeric.Value.Valid||Get(numeric.Key)!=old)throw new Exception("Invalid number overwrote its profile value.");
            bool refused=false;try{ValidateNumberEdits();}catch(InvalidOperationException){refused=true;}if(!refused)throw new Exception("Invalid numeric edit did not block Apply.");
            numeric.Value.Automatic.IsChecked=true;
            var decimalEditor=numberEditors.First(e=>extraNumbers.TryGetValue(e.Key,out var spec)&&!spec.Integer&&spec.Min<=0&&spec.Max>=0.5);
            decimalEditor.Value.Automatic.IsChecked=false;decimalEditor.Value.Input.Text="0.";
            if(decimalEditor.Value.Input.Text!="0.")throw new Exception("Numeric editing rewrote an unfinished decimal.");
            decimalEditor.Value.Input.Text="0.5";
            if(Get(decimalEditor.Key)!="0.5")throw new Exception("Decimal editor did not accept a fractional value.");
        } finally {ApplySettings(new System.Xml.Linq.XElement("profile",before.Select(e=>new System.Xml.Linq.XElement("setting",new System.Xml.Linq.XAttribute("key",e.Key),e.Value))));}
    }
}
