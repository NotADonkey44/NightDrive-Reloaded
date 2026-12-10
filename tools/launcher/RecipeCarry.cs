using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Security.Cryptography;

internal static class RecipeCarry {
    internal const string Origin="launcher-save-origin.txt";
    const string Book="known-pipelines.bin", Shaders="known-shaders.bin";
    static readonly string[] Lists={"early-pipelines.txt","slow-pipelines.txt","static-samplers.txt"};
    static bool Nonempty(string p){return File.Exists(p)&&new FileInfo(p).Length>0;}
    static bool Safe(string p){return (File.GetAttributes(p)&FileAttributes.ReparsePoint)==0;}
    static bool Collect(string root,string dir,Dictionary<string,string> files){if(!Safe(dir))return false;foreach(var f in Directory.GetFiles(dir)){if(!Safe(f))return false;files.Add(f.Substring(root.Length+1),f);}return Directory.GetDirectories(dir).All(d=>Collect(root,d,files));}
    static Dictionary<string,string> Saves(string root){var files=new Dictionary<string,string>(StringComparer.OrdinalIgnoreCase);if(!Directory.Exists(root)||!Safe(root))return null;foreach(var t in Directory.GetDirectories(root)){if(!Safe(t))return null;var s=Path.Combine(t,"saves");if(Directory.Exists(s)&&!Collect(root,s,files))return null;}return files.Count==0?null:files;}
    static byte[] Hash(string path){using(var f=File.OpenRead(path))using(var h=SHA256.Create())return h.ComputeHash(f);}
    static bool Same(Dictionary<string,string> shared,string data){var other=Saves(data);return other!=null&&shared.Count==other.Count&&shared.All(k=>other.ContainsKey(k.Key)&&new FileInfo(k.Value).Length==new FileInfo(other[k.Key]).Length&&Hash(k.Value).SequenceEqual(Hash(other[k.Key])));}
    // Caller holds the per-game lease. An established book is authoritative; never replace it.
    internal static string Seed(string app,string key,string home){var dst=Path.Combine(home,"cache","pipelines");var book=Path.Combine(dst,Book);if(Nonempty(book))return null;
        var data=Path.Combine(SharedGameData.Root(app,key),"data");if(!Directory.Exists(data))return null;var marker=Path.Combine(data,Origin);string sessions=Path.Combine(app,"sessions");if(!Directory.Exists(sessions))return null;
        var dirs=Directory.GetDirectories(sessions).Where(Safe).Select(v=>Path.Combine(v,key)).Where(d=>Directory.Exists(d)&&Safe(d)).ToArray();string source=null;
        if(File.Exists(marker)){string id=File.ReadAllText(marker).Trim();source=dirs.FirstOrDefault(d=>String.Equals(Directory.GetParent(d).Name,id,StringComparison.OrdinalIgnoreCase));}
        else {var saves=Saves(data);if(saves==null)return null;var matches=dirs.Where(d=>Same(saves,Path.Combine(d,"data"))).Take(2).ToArray();if(matches.Length!=1)return null;source=matches[0];}
        var report=SeedFrom(source,home);if(report!=null&&!File.Exists(marker))File.WriteAllText(marker,Directory.GetParent(source).Name);return report;}
    // An explicitly selected previous session already matches the game executable key.
    internal static string SeedFrom(string source,string home){if(source==null||String.Equals(source,home,StringComparison.OrdinalIgnoreCase))return null;var dst=Path.Combine(home,"cache","pipelines");var book=Path.Combine(dst,Book);if(Nonempty(book))return null;var src=Path.Combine(source,"cache","pipelines");if(!Nonempty(Path.Combine(src,Book))||!Nonempty(Path.Combine(src,Shaders)))return null;
        Directory.CreateDirectory(dst);var stage=Path.Combine(dst,".recipe-import-"+Guid.NewGuid().ToString("N"));Directory.CreateDirectory(stage);try{
            foreach(var n in new[]{Shaders,Book}){var f=Path.Combine(src,n);using(var input=File.OpenRead(f))using(var output=File.Create(Path.Combine(stage,n)))input.CopyTo(output);}
            var targetShaders=Path.Combine(dst,Shaders);if(Nonempty(targetShaders)&&!Hash(targetShaders).SequenceEqual(Hash(Path.Combine(stage,Shaders))))return null;
            foreach(var n in Lists){string from=Path.Combine(src,n),to=Path.Combine(dst,n);if(!File.Exists(from))continue;var lines=(File.Exists(to)?File.ReadAllLines(to):new string[0]).Concat(File.ReadAllLines(from)).Where(l=>!String.IsNullOrWhiteSpace(l)).Distinct(StringComparer.Ordinal).ToArray();File.WriteAllLines(Path.Combine(stage,n),lines);}
            // Publish book last. If interrupted, companions are safe to merge again on retry.
            foreach(var n in new[]{Shaders}.Concat(Lists).Concat(new[]{Book})){var f=Path.Combine(stage,n);if(!File.Exists(f))continue;var t=Path.Combine(dst,n);if(File.Exists(t))File.Replace(f,t,null);else File.Move(f,t);}
            var build=Directory.GetParent(source).Name;return "Imported pipeline recipes from "+build+". No compilation started.";
        }finally{if(Directory.Exists(stage))Directory.Delete(stage,true);}}
    internal static void Test(string app){string key="game",sessions=Path.Combine(app,"sessions"),src=Path.Combine(sessions,"previous",key),dst=Path.Combine(sessions,"next",key),sp=Path.Combine(src,"cache","pipelines"),dp=Path.Combine(dst,"cache","pipelines");foreach(var p in new[]{Path.Combine(src,"data"),Path.Combine(SharedGameData.Root(app,key),"data")}){var s=Directory.CreateDirectory(Path.Combine(p,"TITLE","saves")).FullName;File.WriteAllText(Path.Combine(s,"slot"),"same");}Directory.CreateDirectory(sp);Directory.CreateDirectory(dp);foreach(var n in new[]{Book,Shaders,"host-pipelines.bin","warm-done.txt"})File.WriteAllText(Path.Combine(sp,n),n);File.WriteAllLines(Path.Combine(dp,Lists[2]),new[]{"b"});File.WriteAllLines(Path.Combine(sp,Lists[2]),new[]{"a","b"});if(Seed(app,key,dst)==null||!File.Exists(Path.Combine(dp,Book))||File.Exists(Path.Combine(dp,"host-pipelines.bin"))||File.Exists(Path.Combine(dp,"warm-done.txt"))||!File.ReadAllLines(Path.Combine(dp,Lists[2])).SequenceEqual(new[]{"b","a"})||Seed(app,key,dst)!=null)throw new Exception("Recipe migration failed");}
}
