using System;
using System.IO;
using System.Linq;
using System.Reflection;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Markup;

internal static class SaveHistory {
    internal sealed class Row {
        public string PathText {get; private set;} public string Label {get; private set;} public string Detail {get; private set;}
        public Row(string path,bool copy=false){PathText=path;string build=Directory.GetParent(path).Parent.Name;
            Label=build=="1fe66a84"?"UI7 without #2143":build=="8a4ab52c"?"UI7 with #2143":build=="77f13693"?"Earlier launcher session":"Launcher history";
            if(copy)Label=build=="games"?"Shared Night Drive saves":"Launcher session · "+build;
            else Label+="  ·  "+build; DateTime? newest=null; int files=0;
            foreach(var t in Directory.GetDirectories(path)){if(Link(t))continue;var dir=Path.Combine(t,"saves");if(Directory.Exists(dir)&&!Link(dir))Inspect(dir,ref newest,ref files);}
            Detail=newest.HasValue?"Last save-file change: "+newest.Value.ToLocalTime().ToString("g")+"   ·   "+files+" save file"+(files==1?"":"s"):"Storage present; no save files found";
        }
        static bool Link(string p){return (File.GetAttributes(p)&FileAttributes.ReparsePoint)!=0;}
        static void Inspect(string dir,ref DateTime? newest,ref int files){foreach(var f in Directory.EnumerateFiles(dir)){if(Link(f))continue;files++;var date=File.GetLastWriteTimeUtc(f);if(!newest.HasValue||date>newest.Value)newest=date;}foreach(var sub in Directory.EnumerateDirectories(dir))if(!Link(sub))Inspect(sub,ref newest,ref files);}
    }
    internal static Window Create(Window owner,string[] choices,bool copy=false){Window w;using(var s=Assembly.GetExecutingAssembly().GetManifestResourceStream("SaveHistory.xaml"))w=(Window)XamlReader.Load(s);
        w.Owner=owner;w.Resources.MergedDictionaries.Add(owner.Resources);var area=SystemParameters.WorkArea;w.Width=Math.Min(550,area.Width);w.Height=Math.Min(400,area.Height);w.MinWidth=Math.Min(365,area.Width);w.MinHeight=Math.Min(300,area.Height);
        if(copy)((TextBlock)w.FindName("HistoryHint")).Text="Choose a save history to copy into this launcher session. The original stays where it is.";
        var list=(ListBox)w.FindName("Histories");var ok=(Button)w.FindName("Accept");list.ItemsSource=choices.Select(p=>new Row(p,copy)).ToArray();list.SelectedIndex=-1;list.SelectionChanged+=(s,e)=>ok.IsEnabled=list.SelectedItem!=null;ok.Click+=(s,e)=>w.DialogResult=true;w.Loaded+=(s,e)=>list.Focus();return w;
    }
    internal static string Choose(Window owner,string[] choices,bool copy=false){var w=Create(owner,choices,copy);return w.ShowDialog()==true?((Row)((ListBox)w.FindName("Histories")).SelectedItem).PathText:null;}
}
