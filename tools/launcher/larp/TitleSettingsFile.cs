using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Text;
using System.Text.RegularExpressions;
using System.Xml.Linq;

// The title's F10 settings live beside its saves, not in the shader cache.
// Only explicitly chosen profile keys are edited; all other lines and comments
// stay intact. An empty choice keeps the current in-game value. "default" is
// an explicit request for the title default, not a missing environment value.
internal static class TitleSettingsFile {
    internal static string PathFor(string game,string session) {
        string manifest=Path.Combine(game,"MicrosoftGame.config");
        uint id=0;
        if(File.Exists(manifest)) {
            var xml=XElement.Load(manifest);var element=xml.DescendantsAndSelf().FirstOrDefault(e=>e.Name.LocalName=="TitleId");
            string digits=new string((element?.Value??"").Where(c=>!char.IsWhiteSpace(c)).ToArray());
            if(digits.StartsWith("0x",StringComparison.OrdinalIgnoreCase))digits=digits.Substring(2);
            uint.TryParse(digits,NumberStyles.HexNumber,CultureInfo.InvariantCulture,out id);
        }
        return Path.Combine(session,"data",id.ToString("X8",CultureInfo.InvariantCulture),"settings.ini");
    }
    internal static string Merge(string text,IEnumerable<KeyValuePair<string,string>> values) {
        string newline=text.Contains("\r\n")?"\r\n":"\n";
        foreach(var pair in values.Where(p=>p.Key.StartsWith("title:",StringComparison.Ordinal)&&p.Value.Length!=0)) {
            string key=pair.Key.Substring(6);var definition=TitleSettingsCatalog.Entries.FirstOrDefault(e=>e.Key==pair.Key);
            if(definition==null||!definition.Options.Any(o=>o.Substring(o.IndexOf('|')+1)==pair.Value))throw new InvalidDataException("Unsupported title setting: "+key);
            string pattern=@"(?m)^(\s*"+Regex.Escape(key)+@"\s*=\s*)[^;#\r\n]*";
            if(Regex.IsMatch(text,pattern))text=Regex.Replace(text,pattern,m=>m.Groups[1].Value+pair.Value+Regex.Match(m.Value,@"[ \t]*$").Value);
            else {if(text.Length>0&&!text.EndsWith("\n"))text+=newline;text+=key+" = "+pair.Value+newline;}
        }
        return text;
    }
    internal static IEnumerable<KeyValuePair<string,string>> Read(string file) {
        if(!File.Exists(file))yield break;
        string text=File.ReadAllText(file);
        foreach(var entry in TitleSettingsCatalog.Entries) {
            var matches=Regex.Matches(text,@"(?m)^\s*"+Regex.Escape(entry.Key.Substring(6))+@"\s*=\s*([^;#\r\n]*)");
            if(matches.Count==0)continue;string value=matches[matches.Count-1].Groups[1].Value.Trim();
            var option=entry.Options.FirstOrDefault(o=>o.Substring(o.IndexOf('|')+1).Equals(value,StringComparison.OrdinalIgnoreCase));
            if(option==null&&double.TryParse(value,NumberStyles.Float,CultureInfo.InvariantCulture,out var number)) {
                for(int i=0;i<entry.Numbers.Length;i++)if(Math.Abs(entry.Numbers[i]-number)<0.0001){option=entry.Options[i+2];break;}
            }
            if(option!=null)yield return new KeyValuePair<string,string>(entry.Key,option.Substring(option.IndexOf('|')+1));
        }
    }
    internal static Dictionary<string,string> ReadRaw(string file) {
        var values=new Dictionary<string,string>(StringComparer.Ordinal);
        if(!File.Exists(file))return values;
        foreach(string line in File.ReadLines(file)) {var match=Regex.Match(line,@"^\s*([a-zA-Z0-9_]+)\s*=\s*([^;#\r\n]*)");if(match.Success)values[match.Groups[1].Value]=match.Groups[2].Value.Trim();}
        return values;
    }
    internal static void Apply(string file,IEnumerable<KeyValuePair<string,string>> values) {
        var selected=values.Where(p=>p.Key.StartsWith("title:",StringComparison.Ordinal)&&p.Value.Length!=0).ToArray();
        if(selected.Length==0)return;
        string dir=Path.GetDirectoryName(file);Directory.CreateDirectory(dir);
        for(string parent=dir;!string.IsNullOrEmpty(parent);parent=Path.GetDirectoryName(parent))if((File.GetAttributes(parent)&FileAttributes.ReparsePoint)!=0)throw new IOException("Settings cannot be written through a linked directory.");
        if(File.Exists(file)&&(File.GetAttributes(file)&FileAttributes.ReparsePoint)!=0)throw new IOException("Settings cannot be written through a linked file.");
        string old=File.Exists(file)?File.ReadAllText(file):"[graphics]\n";string text=Merge(old,selected);
        if(text==old)return;
        if(File.Exists(file)&&!File.Exists(file+".nightdrive-backup"))File.Copy(file,file+".nightdrive-backup");
        string stage=file+"."+Guid.NewGuid().ToString("N");
        try{File.WriteAllText(stage,text,new UTF8Encoding(false));if(File.Exists(file))File.Replace(stage,file,null);else File.Move(stage,file);}
        finally{if(File.Exists(stage))File.Delete(stage);}
    }
    internal static void Test(string root) {
        TitleSettingsCatalog.Validate();
        var values=new Dictionary<string,string>{{"title:reflection_quality","high"},{"title:motion_blur","off"}};
        string source="[graphics]\r\nreflection_quality = low ; player comment\r\nunknown = keep\r\n";
        string merged=Merge(source,values);
        if(!merged.Contains("reflection_quality = high ; player comment")||!merged.Contains("unknown = keep\r\n")||!merged.Contains("motion_blur = off\r\n"))throw new Exception("Title settings merge lost unrelated content.");
        if(Merge(merged,values)!=merged)throw new Exception("Title settings merge is not idempotent.");
        if(Merge(source,new Dictionary<string,string>{{"title:reflection_quality",""}})!=source)throw new Exception("Unselected settings changed the in-game file.");
        Directory.CreateDirectory(root);string file=Path.Combine(root,"settings.ini");File.WriteAllText(file,source);Apply(file,values);
        if(File.ReadAllText(file+".nightdrive-backup")!=source||File.ReadAllText(file)!=merged)throw new Exception("Title settings backup/write failed.");
        if(!Read(file).OrderBy(e=>e.Key).SequenceEqual(values.OrderBy(e=>e.Key)))throw new Exception("In-game settings import lost recognized choices.");
        File.WriteAllText(file,"reflection_quality = 2\nmotion_blur = 0\n");
        if(!Read(file).OrderBy(e=>e.Key).SequenceEqual(values.OrderBy(e=>e.Key)))throw new Exception("Numeric in-game settings did not map to named choices.");
        bool rejected=false;try{Merge(source,new Dictionary<string,string>{{"title:reflection_quality","injected\nsetting"}});}catch(InvalidDataException){rejected=true;}if(!rejected)throw new Exception("Invalid title value was accepted.");
        string game=Path.Combine(root,"game");Directory.CreateDirectory(game);File.WriteAllText(Path.Combine(game,"MicrosoftGame.config"),"<Game><TitleId>0x0000 1234</TitleId></Game>");
        if(PathFor(game,root)!=Path.Combine(root,"data","00001234","settings.ini"))throw new Exception("Title settings path does not follow the manifest ID.");
    }
}
