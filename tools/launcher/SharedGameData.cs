using System;
using System.IO;
using System.Linq;
using System.Collections.Generic;


// Victory places saves and persistent storage under <data>/<title id>/.
// The game's stable launcher key, not the runtime revision, identifies this root.
internal static class SharedGameData {
    internal static string Root(string app, string key) { return Path.Combine(app,"games",key); }
    internal static FileStream Acquire(string root) {
        Directory.CreateDirectory(root);
        try { return new FileStream(Path.Combine(root,"play.lock"),FileMode.OpenOrCreate,FileAccess.ReadWrite,FileShare.None); }
        catch(IOException ex){throw new IOException("Another launcher may be using this game's saves. Close that game before launching another version.",ex);}
    }
    static void Check(string p){if((File.GetAttributes(p)&FileAttributes.ReparsePoint)!=0)throw new IOException("Save import cannot safely follow a link: "+p);}
    static IEnumerable<string> Parts(string data){Check(data);foreach(var title in Directory.GetDirectories(data)){Check(title);foreach(var n in new[]{"saves","storage"}){string dir=Path.Combine(title,n);if(Directory.Exists(dir)){Check(dir);yield return dir;}}}}
    static void CopyTree(string from,string to){Check(from);Directory.CreateDirectory(to);foreach(var f in Directory.GetFiles(from)){Check(f);File.Copy(f,Path.Combine(to,Path.GetFileName(f)));}foreach(var d in Directory.GetDirectories(from))CopyTree(d,Path.Combine(to,Path.GetFileName(d)));}
    // Caller holds the exclusive game lease through migration AND the child process lifetime.
    internal static string Prepare(string app,string key,Func<string[],string> choose){string root=Root(app,key),dest=Path.Combine(root,"data");if(Directory.Exists(dest))return dest;
        string sessions=Path.Combine(app,"sessions");var candidates=(Directory.Exists(sessions)?Directory.GetDirectories(sessions):new string[0]).Select(v=>Path.Combine(v,key,"data")).Where(d=>Directory.Exists(d)&&Parts(d).Any(p=>Directory.EnumerateFileSystemEntries(p).Any())).OrderBy(s=>s,StringComparer.OrdinalIgnoreCase).ToArray();
        string src=candidates.Length>1?choose(candidates):candidates.FirstOrDefault();if(candidates.Length!=0&&!candidates.Contains(src))throw new OperationCanceledException("Save selection cancelled. No files changed.");
        string tmp=Path.Combine(root,"import-"+Guid.NewGuid().ToString("N"));Directory.CreateDirectory(tmp);try{if(src!=null)foreach(var p in Parts(src)){string title=Directory.GetParent(p).Name;CopyTree(p,Path.Combine(tmp,title,Path.GetFileName(p)));}if(src!=null)File.WriteAllText(Path.Combine(tmp,RecipeCarry.Origin),Directory.GetParent(Directory.GetParent(src).FullName).Name);Directory.Move(tmp,dest);}finally{if(Directory.Exists(tmp))Directory.Delete(tmp,true);}return dest;
    }
    internal static void Test(string app){const string key="fixture";foreach(var v in new[]{"old","new"})foreach(var n in new[]{"saves","storage","temp"}){var p=Path.Combine(app,"sessions",v,key,"data","TITLE",n);Directory.CreateDirectory(p);File.WriteAllText(Path.Combine(p,"sample"),v);}var root=Root(app,key);using(Acquire(root)){bool denied=false;try{using(Acquire(root)){} }catch(IOException){denied=true;}if(!denied)throw new Exception("Concurrent save writer admitted");try{Prepare(app,key,rows=>null);throw new Exception("Cancel ignored");}catch(OperationCanceledException){}string data=Prepare(app,key,rows=>rows.Single(x=>x.Contains(Path.DirectorySeparatorChar+"new"+Path.DirectorySeparatorChar)));if(File.ReadAllText(Path.Combine(data,"TITLE","saves","sample"))!="new"||!File.Exists(Path.Combine(data,"TITLE","storage","sample"))||Directory.Exists(Path.Combine(data,"TITLE","temp")))throw new Exception("Save migration mismatch");File.WriteAllText(Path.Combine(data,"TITLE","saves","sample"),"progress");if(Prepare(app,key,rows=>{throw new Exception("Unexpected second import");})!=data||File.ReadAllText(Path.Combine(data,"TITLE","saves","sample"))!="progress"||File.ReadAllText(Path.Combine(app,"sessions","new",key,"data","TITLE","saves","sample"))!="new")throw new Exception("Shared progress not preserved");}}
}
